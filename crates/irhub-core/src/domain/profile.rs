use crate::domain::settings::DEFAULT_PROFILE_NAME;

/// Profile name validation errors
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileNameError {
    #[error("Enter a profile name.")]
    Empty,
    #[error("Profile names can't contain < > : \" / \\ | ? *")]
    InvalidCharacters,
    #[error("\"{0}\" is reserved by Windows. Choose another name.")]
    Reserved(String),
    #[error("Profile names can't end with a dot or a space.")]
    TrailingDotOrSpace,
    #[error("Profile names can be at most {max} characters.", max = MAX_PROFILE_NAME_LEN)]
    TooLong,
}

pub const MAX_PROFILE_NAME_LEN: usize = 40;

const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Validates a profile / folder name
pub fn validate_profile_name(raw: &str) -> Result<String, ProfileNameError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(ProfileNameError::Empty);
    }
    if name.chars().count() > MAX_PROFILE_NAME_LEN {
        return Err(ProfileNameError::TooLong);
    }
    if name.chars().any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c)) {
        return Err(ProfileNameError::InvalidCharacters);
    }
    if name.ends_with('.') {
        return Err(ProfileNameError::TrailingDotOrSpace);
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        return Err(ProfileNameError::Reserved(name.to_owned()));
    }
    Ok(name.to_owned())
}

/// Result of [`resolve_active_profile`]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveProfile {
    pub active: String,
    /// `Some` when the configured default profile has to change
    pub new_default: Option<String>,
    /// true when no profiles exist and the default one has to be created
    pub create_default: bool,
}

pub fn resolve_active_profile(profiles: &[String], configured_default: &str) -> ActiveProfile {
    let pick = |name: &str| ActiveProfile {
        active: name.to_owned(),
        new_default: (name != configured_default).then(|| name.to_owned()),
        create_default: false,
    };
    match profiles {
        [] => ActiveProfile {
            active: DEFAULT_PROFILE_NAME.to_owned(),
            new_default: (configured_default != DEFAULT_PROFILE_NAME)
                .then(|| DEFAULT_PROFILE_NAME.to_owned()),
            create_default: true,
        },
        [only] => pick(only),
        _ if profiles.iter().any(|p| p == configured_default) => pick(configured_default),
        _ if profiles.iter().any(|p| p == DEFAULT_PROFILE_NAME) => pick(DEFAULT_PROFILE_NAME),
        [first, ..] => pick(first),
    }
}

pub fn same_profile_name(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

pub fn copy_name(base: &str, existing: &[String]) -> String {
    let taken = |n: &str| existing.iter().any(|e| same_profile_name(e, n));
    let first = format!("{base} (copy)");
    if !taken(&first) {
        return first;
    }
    (2..)
        .map(|i| format!("{base} (copy {i})"))
        .find(|n| !taken(n))
        .unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn validates_names() {
        assert_eq!(validate_profile_name("  endurance "), Ok("endurance".into()));
        assert_eq!(validate_profile_name(""), Err(ProfileNameError::Empty));
        assert_eq!(
            validate_profile_name("a/b"),
            Err(ProfileNameError::InvalidCharacters)
        );
        assert!(matches!(
            validate_profile_name("con"),
            Err(ProfileNameError::Reserved(_))
        ));
        assert!(matches!(
            validate_profile_name("COM1.txt"),
            Err(ProfileNameError::Reserved(_))
        ));
        assert_eq!(
            validate_profile_name("x."),
            Err(ProfileNameError::TrailingDotOrSpace)
        );
        assert_eq!(
            validate_profile_name(&"a".repeat(41)),
            Err(ProfileNameError::TooLong)
        );
        assert_eq!(validate_profile_name("GT3 (night)"), Ok("GT3 (night)".into()));
    }

    #[test]
    fn no_profiles_creates_default() {
        let r = resolve_active_profile(&[], "main");
        assert!(r.create_default);
        assert_eq!(r.active, DEFAULT_PROFILE_NAME);
        assert_eq!(r.new_default.as_deref(), Some(DEFAULT_PROFILE_NAME));
    }

    #[test]
    fn single_profile_becomes_default() {
        let r = resolve_active_profile(&names(&["ls"]), "main");
        assert_eq!(r.active, "ls");
        assert_eq!(r.new_default.as_deref(), Some("ls"));
    }

    #[test]
    fn configured_default_wins() {
        let r = resolve_active_profile(&names(&["a", "main", "default profile"]), "main");
        assert_eq!(r.active, "main");
        assert_eq!(r.new_default, None);
    }

    #[test]
    fn falls_back_to_default_profile_then_first() {
        let r = resolve_active_profile(&names(&["a", "default profile"]), "gone");
        assert_eq!(r.active, "default profile");
        let r = resolve_active_profile(&names(&["a", "b"]), "gone");
        assert_eq!(r.active, "a");
        assert_eq!(r.new_default.as_deref(), Some("a"));
    }

    #[test]
    fn names_differing_in_case_are_the_same_profile() {
        assert!(same_profile_name("Main", "mAIN"));
        assert!(same_profile_name("öl", "Öl"));
        assert!(same_profile_name("ÉTÉ", "été"));
        assert!(!same_profile_name("öl", "ol"));
        assert_eq!(copy_name("öl", &names(&["öl", "Öl (COPY)"])), "öl (copy 2)");
    }

    #[test]
    fn copy_names_are_unique() {
        assert_eq!(copy_name("main", &names(&["main"])), "main (copy)");
        assert_eq!(
            copy_name("main", &names(&["main", "main (copy)"])),
            "main (copy 2)"
        );
    }
}
