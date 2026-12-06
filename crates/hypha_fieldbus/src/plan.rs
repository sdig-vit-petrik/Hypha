//! A route's translation plan, compiled once from the route and its ROS schema.
//!
//! Receive (`execute_rx`): a fieldbus dataset to the ROS 1 bytes of one message. The
//! dataset's size and integrity check come first; nothing is written for a refused one.
//! Transmit (`execute_tx`): the ROS 1 bytes of one message to a dataset. The dataset is
//! zeroed, the fields are written, and the CRC, if any, is computed last.
//!
//! Neither allocates.

use std::collections::BTreeMap;

use hypha_wire::crc32::crc32_parts;

use crate::error::{ConfigError, TranslateError};
use crate::field::{Endianness, FieldCodec, Num, ScalarType};
use crate::manifest::{Endpoint, Integrity, Route, crc_ranges};
use crate::ros::{RosProgram, Slots};
use crate::schema::RosSchema;
use crate::supervision::{Health, Supervisor};

/// The compiled plan of one route, with the supervision state of its bus input.
#[derive(Debug, Clone)]
pub struct Plan {
    schema: RosSchema,
    ros: RosProgram,
    fields: Vec<FieldCodec>,
    order: Endianness,
    dataset_size: usize,
    min_len: Option<usize>,
    integrity: Integrity,
    alive_field: Option<usize>,
    supervisor: Supervisor,
}

impl Plan {
    /// The plan of `route` over the message type `schema`. `silence_ms` and
    /// `stagnation_ms` supervise the input of [`Plan::execute_tx`]; zero turns one off.
    ///
    /// # Errors
    /// [`ConfigError::Invalid`] when the schema's type is not the route's, or a field's
    /// path is not a number field of the message.
    pub fn compile(
        route: &Route,
        schema: RosSchema,
        silence_ms: u32,
        stagnation_ms: u32,
    ) -> Result<Self, ConfigError> {
        let context = format!("route `{}`", route.name);
        if schema.data_type != route.msg_type {
            return Err(ConfigError::Invalid(format!(
                "{context}: the topic carries {}, the route names {}",
                schema.data_type, route.msg_type
            )));
        }
        let mapped: BTreeMap<String, usize> = route
            .fields
            .iter()
            .enumerate()
            .map(|(index, field)| (field.msg.clone(), index))
            .collect();
        let ros = RosProgram::compile(&schema, &mapped).map_err(|error| error.within(&context))?;
        let min_len = match route.endpoint {
            Endpoint::Udp { min_len, .. } => min_len,
            Endpoint::Trdp { .. } | Endpoint::CanOpen { .. } => None,
        };
        Ok(Self {
            schema,
            ros,
            fields: route.fields.iter().map(|field| field.codec).collect(),
            order: route.endianness,
            dataset_size: route.dataset_size,
            min_len,
            integrity: route.integrity,
            alive_field: route.alive_field,
            supervisor: Supervisor::new(silence_ms, stagnation_ms, route.alive_field.is_some()),
        })
    }

    /// The ROS type the plan translates.
    #[must_use]
    pub fn schema(&self) -> &RosSchema {
        &self.schema
    }

    /// The bytes of each message [`Plan::execute_rx`] writes.
    #[must_use]
    pub fn message_len(&self) -> usize {
        self.ros.written_len()
    }

    /// The bytes of the dataset.
    #[must_use]
    pub fn dataset_size(&self) -> usize {
        self.dataset_size
    }

    /// The dataset of `received`: exactly the dataset size, or at least the route's
    /// `min_len`, of which the first dataset-size bytes are read.
    fn dataset<'a>(&self, received: &'a [u8]) -> Result<&'a [u8], TranslateError> {
        let expected = self.min_len.unwrap_or(self.dataset_size);
        let fits = match self.min_len {
            Some(min_len) => received.len() >= min_len,
            None => received.len() == self.dataset_size,
        };
        let refused = TranslateError::SizeMismatch { expected, actual: received.len() };
        if fits { received.get(..self.dataset_size).ok_or(refused) } else { Err(refused) }
    }

    /// Translate the fieldbus bytes `received` into the ROS 1 message `out`. Returns the
    /// bytes written, [`Plan::message_len`].
    ///
    /// # Errors
    /// [`TranslateError::SizeMismatch`] for a dataset of the wrong size,
    /// [`TranslateError::Integrity`] for a failed CRC, [`TranslateError::OutOfRange`] for
    /// a value the ROS field cannot hold, and [`TranslateError::OutputTooSmall`].
    pub fn execute_rx(&self, received: &[u8], out: &mut [u8]) -> Result<usize, TranslateError> {
        let dataset = self.dataset(received)?;
        if !self.integrity_holds(dataset) {
            return Err(TranslateError::Integrity);
        }
        let mut reader = DatasetReader { fields: &self.fields, dataset, order: self.order };
        self.ros.write(out, &mut reader)
    }

    /// Translate the ROS 1 message `message` into the dataset `out`, at `now_nanos` on the
    /// framework clock, which the supervision of the bus input reads. Returns the bytes
    /// written, the dataset size.
    ///
    /// # Errors
    /// [`TranslateError::Truncated`] or [`TranslateError::TrailingBytes`] for a message
    /// that is not one of the type, [`TranslateError::OutOfRange`] for a value the
    /// dataset field cannot hold, and [`TranslateError::OutputTooSmall`]. A refused
    /// message does not count as an arrival.
    pub fn execute_tx(
        &mut self,
        message: &[u8],
        out: &mut [u8],
        now_nanos: i64,
    ) -> Result<usize, TranslateError> {
        let needed = TranslateError::OutputTooSmall { needed: self.dataset_size };
        let dataset = out.get_mut(..self.dataset_size).ok_or(needed)?;
        dataset.fill(0);
        let mut writer = DatasetWriter {
            fields: &self.fields,
            dataset,
            order: self.order,
            alive_field: self.alive_field,
            alive: None,
        };
        self.ros.read(message, &mut writer)?;
        let alive = writer.alive;
        self.seal(dataset)?;
        self.supervisor.observe(now_nanos, alive);
        Ok(self.dataset_size)
    }

    /// The health of the bus input at `now_nanos`, as [`Plan::execute_tx`] saw it.
    #[must_use]
    pub fn health(&self, now_nanos: i64) -> Health {
        self.supervisor.health(now_nanos)
    }

    fn integrity_holds(&self, dataset: &[u8]) -> bool {
        match self.crc(dataset) {
            None => true,
            Some((crc, stored)) => stored == Some(crc),
        }
    }

    /// Write the CRC of `dataset` into it, when the route has one.
    fn seal(&self, dataset: &mut [u8]) -> Result<(), TranslateError> {
        let Integrity::Fcs32 { crc_offset, byte_order, .. } = self.integrity else {
            return Ok(());
        };
        let Some((crc, _)) = self.crc(dataset) else {
            return Err(TranslateError::Integrity);
        };
        let codec =
            FieldCodec { offset: crc_offset, scalar: ScalarType::U32, bits: None, scale: 1.0 };
        codec.write(dataset, byte_order, Num::Unsigned(u64::from(crc)), 0)
    }

    /// The CRC of `dataset` and the one stored in it, `None` without a CRC.
    fn crc(&self, dataset: &[u8]) -> Option<(u32, Option<u32>)> {
        let Integrity::Fcs32 { crc_offset, coverage, byte_order } = self.integrity else {
            return None;
        };
        let (_, [first, second]) = crc_ranges(self.dataset_size, crc_offset, coverage)?;
        let first = dataset.get(first).unwrap_or_default();
        let second = dataset.get(second).unwrap_or_default();
        let codec =
            FieldCodec { offset: crc_offset, scalar: ScalarType::U32, bits: None, scale: 1.0 };
        let stored = match codec.read(dataset, byte_order) {
            Ok(Num::Unsigned(stored)) => u32::try_from(stored).ok(),
            _ => None,
        };
        Some((crc32_parts(&[first, second]), stored))
    }
}

struct DatasetReader<'a> {
    fields: &'a [FieldCodec],
    dataset: &'a [u8],
    order: Endianness,
}

impl Slots for DatasetReader<'_> {
    fn value(&mut self, slot: usize) -> Result<Num, TranslateError> {
        let field = self.fields.get(slot).ok_or(TranslateError::OutOfRange { field: slot })?;
        field.read(self.dataset, self.order)
    }

    fn take(&mut self, slot: usize, _value: Num) -> Result<(), TranslateError> {
        Err(TranslateError::OutOfRange { field: slot })
    }
}

struct DatasetWriter<'a> {
    fields: &'a [FieldCodec],
    dataset: &'a mut [u8],
    order: Endianness,
    alive_field: Option<usize>,
    alive: Option<Num>,
}

impl Slots for DatasetWriter<'_> {
    fn value(&mut self, slot: usize) -> Result<Num, TranslateError> {
        Err(TranslateError::OutOfRange { field: slot })
    }

    fn take(&mut self, slot: usize, value: Num) -> Result<(), TranslateError> {
        let field = self.fields.get(slot).ok_or(TranslateError::OutOfRange { field: slot })?;
        field.write(self.dataset, self.order, value, slot)?;
        if self.alive_field == Some(slot) {
            self.alive = Some(value);
        }
        Ok(())
    }
}
