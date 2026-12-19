//! The "About" box.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct About {
    pub version: String,
    pub license: String,
    /// The source code at the running version: the tag or commit set in `VOCAL_SOURCE_REF` by
    /// the release workflow, otherwise the repository.
    pub source_url: String,
}

pub fn about_info() -> About {
    let repository = env!("CARGO_PKG_REPOSITORY");
    let source_url = match option_env!("VOCAL_SOURCE_REF") {
        Some(reference) if !reference.is_empty() => format!("{repository}/tree/{reference}"),
        _ => repository.to_owned(),
    };
    About {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        license: env!("CARGO_PKG_LICENSE").to_owned(),
        source_url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_names_the_license_and_the_source() {
        let about = about_info();
        assert_eq!(about.license, "AGPL-3.0-only");
        assert!(
            about
                .source_url
                .starts_with("https://github.com/Amileni/vocal")
        );
        assert_eq!(about.version, env!("CARGO_PKG_VERSION"));
    }
}
