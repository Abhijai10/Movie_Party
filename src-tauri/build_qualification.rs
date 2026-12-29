//! Additive native build qualification. Source/version is not profile or
//! transport evidence. This module is deliberately pure for exact fixture
//! evaluation without invoking the actual product builder.
pub struct Inputs<'a> {
    pub source: &'a str,
    pub version: &'a str,
    pub profile: &'a str,
    pub opt_level: &'a str,
    pub debug: &'a str,
    pub debug_assertions: bool,
    pub target_os: &'a str,
    pub developer_transport: bool,
    pub reviewed_source: bool,
}

pub fn marker(i: Inputs<'_>) -> String {
    let profile = if i.profile == "release"
        && i.opt_level == "3"
        && i.debug == "false"
        && !i.debug_assertions
    {
        "release"
    } else {
        "developer"
    };
    let route = if i.developer_transport {
        "w2-developer-candidate"
    } else {
        match i.target_os {
            "macos" => "system-curl",
            "windows" => "legacy-cli",
            _ => "unsupported",
        }
    };
    let authority = if i.reviewed_source {
        "tracked-clean-source"
    } else {
        "unattested-source"
    };
    format!(
        "MP_BUILD_QUALIFICATION_V1|{}|{}|{profile}|{route}|{authority}|",
        i.source, i.version
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    fn inputs(target_os: &'static str) -> Inputs<'static> {
        Inputs {
            source: SHA,
            version: "0.9.13",
            profile: "release",
            opt_level: "3",
            debug: "false",
            debug_assertions: false,
            target_os,
            developer_transport: false,
            reviewed_source: true,
        }
    }

    #[test]
    fn native_release_profiles_distinguish_actual_route_and_source_authority() {
        assert_eq!(
            marker(inputs("macos")),
            format!(
                "MP_BUILD_QUALIFICATION_V1|{SHA}|0.9.13|release|system-curl|tracked-clean-source|"
            )
        );
        assert_eq!(
            marker(inputs("windows")),
            format!(
                "MP_BUILD_QUALIFICATION_V1|{SHA}|0.9.13|release|legacy-cli|tracked-clean-source|"
            )
        );
        let mut i = inputs("windows");
        i.reviewed_source = false;
        assert!(marker(i).ends_with("|release|legacy-cli|unattested-source|"));
        let mut i = inputs("windows");
        i.developer_transport = true;
        assert!(marker(i).ends_with("|release|w2-developer-candidate|tracked-clean-source|"));
    }

    #[test]
    fn debug_or_partial_optimization_never_names_a_release_profile() {
        for i in [
            Inputs {
                profile: "debug",
                ..inputs("windows")
            },
            Inputs {
                opt_level: "0",
                ..inputs("windows")
            },
            Inputs {
                debug: "true",
                ..inputs("windows")
            },
            Inputs {
                debug_assertions: true,
                ..inputs("windows")
            },
            Inputs {
                profile: "custom",
                ..inputs("windows")
            },
        ] {
            assert!(marker(i).ends_with("|developer|legacy-cli|tracked-clean-source|"));
        }
    }
}
