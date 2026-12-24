//! Schema record framing tests.
#![cfg(test)]
use hypha_wire::crc32c::crc32c;
use hypha_wire::schema_record::{
    MAX_SCHEMA_RECORD_LEN, SchemaRecordError, parse_schema_record, schema_record_frame_len,
    write_schema_record,
};

const TYPE: &str = "std_msgs/String";
const MD5: &str = "99222222222222222222222222222222";
const DEF: &str = "string data\n";

#[test]
fn schema_record_round_trips_with_footer() {
    let size = schema_record_frame_len(TYPE.len(), MD5.len(), DEF.len()).unwrap();
    let mut bytes = vec![0; size];
    assert_eq!(write_schema_record(&mut bytes, TYPE, MD5, DEF).unwrap(), size);
    let parsed = parse_schema_record(&bytes).unwrap();
    assert_eq!((parsed.data_type(), parsed.md5(), parsed.definition()), (TYPE, MD5, DEF));
}

#[test]
fn corrupt_footer_is_rejected() {
    let size = schema_record_frame_len(TYPE.len(), MD5.len(), DEF.len()).unwrap();
    let mut bytes = vec![0; size];
    write_schema_record(&mut bytes, TYPE, MD5, DEF).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    assert_eq!(parse_schema_record(&bytes), Err(SchemaRecordError::InvalidFrame));
}

#[test]
fn invalid_fields_are_rejected() {
    let mut bytes = vec![0; MAX_SCHEMA_RECORD_LEN];
    assert_eq!(write_schema_record(&mut bytes, "", MD5, DEF), Err(SchemaRecordError::WrongType));
    assert_eq!(write_schema_record(&mut bytes, TYPE, "bad", DEF), Err(SchemaRecordError::WrongMd5));
    assert_eq!(
        write_schema_record(&mut bytes, TYPE, MD5, ""),
        Err(SchemaRecordError::EmptyDefinition)
    );
}

#[test]
fn a_data_type_longer_than_its_u16_length_field_is_rejected() {
    let longest = "t".repeat(usize::from(u16::MAX));
    let too_long = "t".repeat(usize::from(u16::MAX) + 1);
    let mut bytes = vec![0; MAX_SCHEMA_RECORD_LEN];
    // The longest name still fits its field; the record is then too large for the limit.
    assert_eq!(
        write_schema_record(&mut bytes, &longest, MD5, DEF),
        Err(SchemaRecordError::OversizedRecord)
    );
    assert_eq!(
        write_schema_record(&mut bytes, &too_long, MD5, DEF),
        Err(SchemaRecordError::WrongType)
    );
}

/// A record with the given payload parts, sealed with the right magic and CRC-32C.
fn sealed_record(data_type: &[u8], md5: &[u8], definition: &[u8]) -> Vec<u8> {
    let mut record = 0x3558_4F49_u32.to_le_bytes().to_vec();
    record.extend([0; 40]);
    record.extend(u16::try_from(data_type.len()).unwrap().to_le_bytes());
    for part in [data_type, md5, definition] {
        record.extend(part);
    }
    let crc = crc32c(&record);
    record.extend(crc.to_le_bytes());
    record
}

#[test]
fn a_sealed_record_the_writer_would_refuse_is_read_back_or_rejected_by_its_content() {
    let record = sealed_record(TYPE.as_bytes(), MD5.as_bytes(), DEF.as_bytes());
    assert_eq!(parse_schema_record(&record).unwrap().definition(), DEF);
    // An empty definition is well formed on the wire and refused as a schema.
    let empty = sealed_record(TYPE.as_bytes(), MD5.as_bytes(), b"");
    assert_eq!(parse_schema_record(&empty), Err(SchemaRecordError::EmptyDefinition));
    // The definition text must be UTF-8.
    let binary = sealed_record(TYPE.as_bytes(), MD5.as_bytes(), &[0xFF, 0xFE]);
    assert_eq!(parse_schema_record(&binary), Err(SchemaRecordError::InvalidUtf8));
    // The shortest payload names a type of one byte and an MD5; one byte less is no record.
    let shortest = sealed_record(b"T", MD5.as_bytes(), b"");
    assert_eq!(parse_schema_record(&shortest), Err(SchemaRecordError::EmptyDefinition));
    let too_short = sealed_record(b"", MD5.as_bytes(), b"");
    assert_eq!(parse_schema_record(&too_short), Err(SchemaRecordError::InvalidFrame));
}

#[test]
fn a_record_is_at_most_as_long_as_the_limit() {
    let longest = "d"
        .repeat(MAX_SCHEMA_RECORD_LEN - schema_record_frame_len(TYPE.len(), MD5.len(), 0).unwrap());
    let mut bytes = vec![0; MAX_SCHEMA_RECORD_LEN + 1];
    let written = write_schema_record(&mut bytes, TYPE, MD5, &longest);
    assert_eq!(written, Ok(MAX_SCHEMA_RECORD_LEN));
    let record = parse_schema_record(&bytes[..MAX_SCHEMA_RECORD_LEN]).unwrap();
    assert_eq!(record.definition(), longest);

    let oversized = Err(SchemaRecordError::OversizedRecord);
    assert_eq!(write_schema_record(&mut bytes, TYPE, MD5, &format!("{longest}d")), oversized);
    assert_eq!(parse_schema_record(&bytes).map(|_| 0), oversized);
    assert_eq!(write_schema_record(&mut [0; 36], TYPE, MD5, DEF), oversized, "a short buffer");
}

#[test]
fn only_lower_case_hex_md5_is_an_identity() {
    assert!(hypha_wire::is_valid_md5(MD5));
    let upper = "0123456789ABCDEF0123456789ABCDEF";
    assert!(!hypha_wire::is_valid_md5(upper));
    assert_eq!(hypha_wire::schema_hash_from_md5(upper), None);
    assert_eq!(hypha_wire::schema_hash_from_md5("0123456789abcdef"), None);
    assert_eq!(hypha_wire::schema_hash_from_md5("+a+a+a+a+a+a+a+a+a+a+a+a+a+a+a+a"), None);
    assert_eq!(
        hypha_wire::schema_hash_from_md5("0123456789abcdef0123456789abcdef"),
        Some(u64::from_le_bytes([0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]))
    );
    let mut bytes = vec![0; MAX_SCHEMA_RECORD_LEN];
    assert_eq!(write_schema_record(&mut bytes, TYPE, upper, DEF), Err(SchemaRecordError::WrongMd5));
}
