//! The strict reader of a route's `[routes.endpoint]` parameters. Every bridge, built in
//! or custom, reads its endpoint table through it: the kind, the types, the ranges and
//! unknown keys are checked in one place.

use hypha_fieldbus::Route;
use hypha_fieldbus::manifest::EndpointParam;

use crate::{Cause, Refused};

/// The parameters of one route, read by the bridge of one kind. A getter that fails
/// returns `None` or a default and keeps the first refusal: call
/// [`EndpointParams::finish`] before using any value.
#[derive(Debug)]
pub struct EndpointParams<'route> {
    route: &'route Route,
    taken: Vec<&'route str>,
    refusal: Option<Refused>,
}

impl<'route> EndpointParams<'route> {
    /// The parameters of `route`, read by the bridge of `kind`.
    #[must_use]
    pub fn new(route: &'route Route, kind: &str) -> Self {
        let mut params = Self { route, taken: Vec::new(), refusal: None };
        if route.endpoint.kind != kind {
            params.fail(&format!("its kind is not `{kind}`"));
        }
        params
    }

    fn fail(&mut self, reason: &str) {
        if self.refusal.is_none() {
            let reason = format!("endpoint: {reason}");
            self.refusal = Some(Refused::of_route(self.route, Cause::Config, &reason));
        }
    }

    /// The value of `key`, marked as read.
    fn find(&mut self, key: &str) -> Option<&'route EndpointParam> {
        let (name, value) = self.route.endpoint.params.iter().find(|(name, _)| name == key)?;
        if !self.taken.contains(&name.as_str()) {
            self.taken.push(name);
        }
        Some(value)
    }

    /// The value of `key` that `pick` takes; a refusal when it holds another type.
    fn typed<T>(
        &mut self,
        key: &str,
        what: &str,
        pick: impl FnOnce(&'route EndpointParam) -> Option<T>,
    ) -> Option<T> {
        let picked = pick(self.find(key)?);
        if picked.is_none() {
            self.fail(&format!("`{key}` must be {what}"));
        }
        picked
    }

    /// The string `key`, when present.
    pub fn optional_string(&mut self, key: &str) -> Option<&'route str> {
        self.typed(key, "a string", |value| match value {
            EndpointParam::String(text) => Some(text.as_str()),
            _ => None,
        })
    }

    /// The boolean `key`, when present.
    pub fn optional_bool(&mut self, key: &str) -> Option<bool> {
        self.typed(key, "a boolean", |value| match value {
            EndpointParam::Bool(flag) => Some(*flag),
            _ => None,
        })
    }

    /// The integer `key` in `min..=max`, when present.
    pub fn optional_int(&mut self, key: &str, min: i64, max: i64) -> Option<i64> {
        let value = self.typed(key, "an integer", |value| match value {
            EndpointParam::Integer(number) => Some(*number),
            _ => None,
        })?;
        if (min..=max).contains(&value) {
            return Some(value);
        }
        self.fail(&format!("`{key}` must be an integer in {min}..{max}"));
        None
    }

    /// The number `key`, when present. An integer is a number too.
    pub fn optional_float(&mut self, key: &str) -> Option<f64> {
        self.typed(key, "a number", |value| match value {
            EndpointParam::Float(number) => Some(*number),
            // The nearest float: a parameter is a setting, not a count.
            #[expect(
                clippy::cast_precision_loss,
                reason = "a setting, rounded to the nearest float"
            )]
            EndpointParam::Integer(number) => Some(*number as f64),
            _ => None,
        })
    }

    /// The string `key`; a refusal and an empty string when it is missing.
    pub fn required_string(&mut self, key: &str) -> &'route str {
        let value = self.optional_string(key);
        if value.is_none() {
            self.fail(&format!("`{key}` is required"));
        }
        value.unwrap_or_default()
    }

    /// The integer `key` in `min..=max`; a refusal and `min` when it is missing.
    pub fn required_int(&mut self, key: &str, min: i64, max: i64) -> i64 {
        let value = self.optional_int(key, min, max);
        if value.is_none() {
            self.fail(&format!("`{key}` is required"));
        }
        value.unwrap_or(min)
    }

    /// The first refusal: a route of another kind, a missing or wrong value, or a key of
    /// the endpoint table that was not read.
    ///
    /// # Errors
    /// [`Cause::Config`], with the route and the key in the reason.
    pub fn finish(self) -> Result<(), Refused> {
        if let Some(refusal) = self.refusal {
            return Err(refusal);
        }
        let unread = self
            .route
            .endpoint
            .params
            .iter()
            .find(|(name, _)| !self.taken.contains(&name.as_str()));
        match unread {
            Some((name, _)) => Err(Refused::of_route(
                self.route,
                Cause::Config,
                &format!("endpoint: unknown key `{name}`"),
            )),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use hypha_fieldbus::{Route, parse_manifest};

    use super::EndpointParams;

    /// A route whose endpoint table is `endpoint`.
    fn route(endpoint: &str) -> Route {
        let text = format!(
            "[cycle]\nrate_hz = 100\n[[routes]]\nname = \"door\"\ndirection = \"in\"\n\
             shm_topic = \"/door\"\nmsg_type = \"train_msgs/DoorCommand\"\n\
             endpoint = {{ {endpoint} }}\ndataset_size = 2\n\
             [[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\n"
        );
        let manifest = parse_manifest(&text).unwrap_or_else(|error| panic!("{error}"));
        manifest.routes.into_iter().next().unwrap_or_else(|| panic!("no route"))
    }

    #[test]
    fn every_type_is_read_and_an_integer_is_a_number() {
        let route = route(
            "kind = \"demo\", ip = \"10.0.0.1\", port = 9, gain = 1.5, offset = 2, fast = true",
        );
        let mut params = EndpointParams::new(&route, "demo");
        assert_eq!(params.required_string("ip"), "10.0.0.1");
        assert_eq!(params.required_int("port", 1, 65535), 9);
        assert_eq!(params.optional_float("gain"), Some(1.5));
        assert_eq!(params.optional_float("offset"), Some(2.0));
        assert_eq!(params.optional_bool("fast"), Some(true));
        assert_eq!(params.optional_string("absent"), None);
        assert_eq!(params.finish(), Ok(()));
    }

    #[test]
    fn the_first_refusal_names_the_route_and_the_key() {
        type Read = fn(&mut EndpointParams<'_>);
        let cases: [(&str, &str, Read, &str); 6] = [
            ("kind = \"udp\"", "demo", |_| {}, "its kind is not `demo`"),
            (
                "kind = \"demo\"",
                "demo",
                |params| _ = params.required_string("ip"),
                "`ip` is required",
            ),
            (
                "kind = \"demo\", port = \"9\"",
                "demo",
                |params| _ = params.required_int("port", 1, 9),
                "`port` must be an integer",
            ),
            (
                "kind = \"demo\", port = 10",
                "demo",
                |params| _ = params.optional_int("port", 1, 9),
                "`port` must be an integer in 1..9",
            ),
            (
                "kind = \"demo\", gain = true",
                "demo",
                |params| _ = params.optional_float("gain"),
                "`gain` must be a number",
            ),
            ("kind = \"demo\", extra = 1", "demo", |_| {}, "unknown key `extra`"),
        ];
        for (endpoint, kind, read, expected) in cases {
            let route = route(endpoint);
            let mut params = EndpointParams::new(&route, kind);
            read(&mut params);
            let refused = params.finish().expect_err(expected);
            assert_eq!(refused.reason, format!("route `door`: endpoint: {expected}"));
        }
    }
}
