fn package_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn main() {
    let _ = package_version();
}

#[cfg(test)]
mod tests {
    use super::package_version;

    #[test]
    fn version_matches_pinned_package_version() {
        assert_eq!(package_version(), "0.4.3");
    }
}
