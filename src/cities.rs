//! The cities Rally has courts in, matching `data/courts.json`.

/// Every known city, in name order. Stats list cities in this order.
pub const CITIES: [&str; 3] = ["Highlands Ranch", "Hoboken", "Santa Monica"];

/// Whether `name` is one of [`CITIES`] (exact, case-sensitive).
pub fn is_known_city(name: &str) -> bool {
    CITIES.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn cities_match_court_data() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/data/courts.json");
        let data: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let from_data: BTreeSet<&str> = data["courts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|court| court["city"].as_str().unwrap())
            .collect();
        let expected: BTreeSet<&str> = CITIES.into_iter().collect();
        assert_eq!(from_data, expected);
        let mut sorted = CITIES;
        sorted.sort();
        assert_eq!(sorted, CITIES, "CITIES is in name order");
    }

    #[test]
    fn membership_is_exact() {
        assert!(is_known_city("Hoboken"));
        assert!(!is_known_city("hoboken"));
        assert!(!is_known_city("Hoboken "));
        assert!(!is_known_city(""));
    }
}
