//! Environment variable and simple INI parsing helpers.
//!
//! - [`parse_env`] and [`parse_env_string`]: Read and convert environment variables,
//!   logging and falling back to defaults on failure.
//! - [`parse_simple_ini`]: Parses simple `[section]` and `key = value` configuration.

use log::warn;
use std::collections::HashMap;
use std::env;
use std::str::FromStr;

/// Parses an environment variable as the requested type.
///
/// # Arguments
/// - `key`: Environment variable name.
/// - `default`: Value used if the variable is absent or cannot be parsed.
///
/// # Error handling
/// - Missing variable: Uses the default and logs at debug level.
/// - Parse failure: Uses the default and logs at warn level.
pub fn parse_env<T>(key: &str, default: T) -> T
where
    T: FromStr + Copy,
{
    match env::var(key) {
        Ok(value) => match value.parse::<T>() {
            Ok(parsed) => parsed,
            Err(_) => {
                warn!("common.cfghlp: cfg-helper.env.parse.failed name={key} val={value:?}");
                default
            }
        },
        Err(env::VarError::NotPresent) => {
            // A missing variable is normal, so log it at debug level.
            log::debug!("common.cfghlp: cfg-helper.env.not-set name={key}");
            default
        }
        Err(env::VarError::NotUnicode(_)) => {
            warn!("common.cfghlp: cfg-helper.env.invalid-utf8 name={key}");
            default
        }
    }
}

/// Parses one field from an INI section map into `slot`; missing or invalid values
/// silently retain the default without logging.
pub fn parse_field_silent<T>(section: &HashMap<String, String>, name: &str, slot: &mut T)
where
    T: FromStr + Copy,
{
    if let Some(val) = section.get(name) {
        if let Ok(parsed) = val.parse::<T>() {
            *slot = parsed;
        }
    }
}

/// Parses an environment variable as a String.
///
/// # Arguments
/// - `key`: Environment variable name.
/// - `default`: Default value.
pub fn parse_env_string(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| {
        log::debug!("common.cfghlp: cfg-helper.env.not-set.with-default name={key} fb={default}");
        default.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_env_with_valid_value() {
        env::set_var("KUNLUN_TEST_PORT_VALID", "8080");
        let port: u16 = parse_env("KUNLUN_TEST_PORT_VALID", 7700);
        assert_eq!(port, 8080);
        env::remove_var("KUNLUN_TEST_PORT_VALID");
    }

    #[test]
    fn test_parse_env_with_invalid_value() {
        env::set_var("KUNLUN_TEST_PORT_INVALID", "invalid");
        let port: u16 = parse_env("KUNLUN_TEST_PORT_INVALID", 7700);
        assert_eq!(port, 7700); // Should use the default.
        env::remove_var("KUNLUN_TEST_PORT_INVALID");
    }

    #[test]
    fn test_parse_env_with_missing_value() {
        env::remove_var("TEST_MISSING");
        let port: u16 = parse_env("TEST_MISSING", 7700);
        assert_eq!(port, 7700); // Should use the default.
    }

    #[test]
    fn test_parse_env_string() {
        env::set_var("TEST_HOST", "localhost");
        let host = parse_env_string("TEST_HOST", "0.0.0.0");
        assert_eq!(host, "localhost");
        env::remove_var("TEST_HOST");
    }

    #[test]
    fn test_parse_env_string_with_missing_value() {
        env::remove_var("TEST_MISSING_HOST");
        let host = parse_env_string("TEST_MISSING_HOST", "default.example.com");
        assert_eq!(host, "default.example.com");
    }

    #[test]
    fn test_parse_env_with_fallback_u32() {
        env::set_var("TEST_U32", "42");
        let value: u32 = parse_env("TEST_U32", 100);
        assert_eq!(value, 42);
        env::remove_var("TEST_U32");
    }

    #[test]
    fn test_parse_env_with_fallback_u64() {
        env::set_var("TEST_U64", "9876543210");
        let value: u64 = parse_env("TEST_U64", 0);
        assert_eq!(value, 9876543210);
        env::remove_var("TEST_U64");
    }

    #[test]
    fn test_parse_env_with_fallback_usize() {
        env::set_var("TEST_USIZE", "1024");
        let value: usize = parse_env("TEST_USIZE", 512);
        assert_eq!(value, 1024);
        env::remove_var("TEST_USIZE");
    }

    #[test]
    fn test_parse_env_with_fallback_bool() {
        env::set_var("TEST_BOOL", "true");
        let value: bool = parse_env("TEST_BOOL", false);
        assert!(value);
        env::remove_var("TEST_BOOL");
    }

    #[test]
    fn test_parse_env_with_fallback_bool_invalid() {
        env::set_var("TEST_BOOL_INVALID", "not_a_bool");
        let value: bool = parse_env("TEST_BOOL_INVALID", false);
        assert!(!value); // Should use the default.
        env::remove_var("TEST_BOOL_INVALID");
    }

    #[test]
    fn test_parse_env_with_fallback_i32() {
        env::set_var("TEST_I32", "-42");
        let value: i32 = parse_env("TEST_I32", 0);
        assert_eq!(value, -42);
        env::remove_var("TEST_I32");
    }

    #[test]
    fn test_parse_env_with_fallback_negative_invalid() {
        // Parsing a negative value as u16 should fail and use the default.
        env::set_var("TEST_NEGATIVE", "-100");
        let value: u16 = parse_env("TEST_NEGATIVE", 7700);
        assert_eq!(value, 7700);
        env::remove_var("TEST_NEGATIVE");
    }

    #[test]
    fn test_parse_env_with_fallback_overflow() {
        // Check overflow (u8 has a maximum of 255).
        env::set_var("TEST_OVERFLOW", "300");
        let value: u8 = parse_env("TEST_OVERFLOW", 100);
        assert_eq!(value, 100); // Should use the default.
        env::remove_var("TEST_OVERFLOW");
    }

    #[test]
    fn test_parse_env_with_fallback_zero() {
        env::set_var("TEST_ZERO", "0");
        let value: u16 = parse_env("TEST_ZERO", 7700);
        assert_eq!(value, 0);
        env::remove_var("TEST_ZERO");
    }

    #[test]
    fn test_parse_env_with_fallback_max_u16() {
        env::set_var("TEST_MAX", "65535");
        let value: u16 = parse_env("TEST_MAX", 0);
        assert_eq!(value, 65535);
        env::remove_var("TEST_MAX");
    }

    #[test]
    fn test_parse_env_with_whitespace() {
        // An environment variable value with whitespace should fail to parse.
        env::set_var("TEST_WHITESPACE", " 8080 ");
        let value: u16 = parse_env("TEST_WHITESPACE", 7700);
        assert_eq!(value, 7700); // Whitespace should cause fallback to the default.
        env::remove_var("TEST_WHITESPACE");
    }

    #[test]
    fn test_parse_env_with_empty_string() {
        env::set_var("TEST_EMPTY", "");
        let value: u16 = parse_env("TEST_EMPTY", 7700);
        assert_eq!(value, 7700); // An empty string should cause fallback to the default.
        env::remove_var("TEST_EMPTY");
    }

    #[test]
    fn test_parse_env_string_empty_default() {
        env::remove_var("TEST_EMPTY_DEFAULT");
        let value = parse_env_string("TEST_EMPTY_DEFAULT", "");
        assert_eq!(value, "");
    }

    #[test]
    fn test_parse_env_string_with_special_chars() {
        env::set_var("TEST_SPECIAL", "user:password@host:1234");
        let value = parse_env_string("TEST_SPECIAL", "default");
        assert_eq!(value, "user:password@host:1234");
        env::remove_var("TEST_SPECIAL");
    }

    #[test]
    fn test_parse_env_string_with_unicode() {
        env::set_var("TEST_UNICODE", "café");
        let value = parse_env_string("TEST_UNICODE", "default");
        assert_eq!(value, "café");
        env::remove_var("TEST_UNICODE");
    }

    #[test]
    fn test_parse_env_f64() {
        env::set_var("TEST_F64", "1.25");
        let value: f64 = parse_env("TEST_F64", 0.0);
        assert!((value - 1.25).abs() < 0.00001);
        env::remove_var("TEST_F64");
    }

    #[test]
    fn test_parse_env_multiple_sequential_calls() {
        // Check that repeated calls work correctly.
        env::set_var("TEST_SEQ_1", "100");
        env::set_var("TEST_SEQ_2", "200");
        env::set_var("TEST_SEQ_3", "300");

        let v1: u32 = parse_env("TEST_SEQ_1", 0);
        let v2: u32 = parse_env("TEST_SEQ_2", 0);
        let v3: u32 = parse_env("TEST_SEQ_3", 0);

        assert_eq!(v1, 100);
        assert_eq!(v2, 200);
        assert_eq!(v3, 300);

        env::remove_var("TEST_SEQ_1");
        env::remove_var("TEST_SEQ_2");
        env::remove_var("TEST_SEQ_3");
    }

    // Windows environment variable names are case-insensitive; verify this only on Unix.
    #[cfg(unix)]
    #[test]
    fn test_parse_env_case_sensitive() {
        // Environment variable names are case-sensitive.
        env::set_var("TEST_CASE", "123");
        env::remove_var("test_case");

        let value: u32 = parse_env("TEST_CASE", 0);
        assert_eq!(value, 123);

        let value2: u32 = parse_env("test_case", 999);
        assert_eq!(value2, 999); // The lowercase name is absent, so use the default.

        env::remove_var("TEST_CASE");
    }
}

/// Parses a simple INI configuration file.
///
/// # Format
/// - Section: `[section_name]`.
/// - Key-value pair: `key = value`.
/// - Comment line: Starts with `#` or `;`.
/// - Inline comment: `key = value # comment` or `key = value ; comment`.
/// - Empty lines are ignored.
/// - Nested sections are unsupported.
/// - Key-value pairs before the first section are ignored.
///
/// # Arguments
/// - `content`: INI file content.
///
/// # Returns
/// A `HashMap<String, HashMap<String, String>>` mapping sections to key-value maps.
///
/// # Example
/// ```
/// use kunlun_common::config_helpers::parse_simple_ini;
///
/// let ini_content = r#"
/// # Configuration file
/// [database]
/// host = localhost
/// port = 5432
///
/// [cache]
/// ttl = 300 # cache duration
/// "#;
///
/// let config = parse_simple_ini(ini_content);
/// assert_eq!(config["database"]["host"], "localhost");
/// assert_eq!(config["cache"]["ttl"], "300");
/// ```
pub fn parse_simple_ini(content: &str) -> HashMap<String, HashMap<String, String>> {
    let mut result: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut current_section: Option<String> = None;

    for line in content.lines() {
        let line = line.trim();

        // Skip comments and empty lines.
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }

        // Section header
        if line.starts_with('[') && line.ends_with(']') {
            let section_name = line[1..line.len() - 1].trim().to_string();
            current_section = Some(section_name.clone());
            result.entry(section_name).or_default();
            continue;
        }

        // Key-value pair
        if let Some(section) = &current_section {
            if let Some(pos) = line.find('=') {
                let key = line[..pos].trim().to_string();
                let value_part = &line[pos + 1..];
                // Remove inline comments introduced by # or ;.
                let value = if let Some(comment_pos) = value_part.find('#') {
                    value_part[..comment_pos].trim().to_string()
                } else if let Some(comment_pos) = value_part.find(';') {
                    value_part[..comment_pos].trim().to_string()
                } else {
                    value_part.trim().to_string()
                };
                result.get_mut(section).unwrap().insert(key, value);
            }
        }
    }

    result
}

#[cfg(test)]
mod ini_parser_tests {
    use super::*;

    #[test]
    fn test_parse_simple_ini_basic() {
        let content = r#"
[section1]
key1 = value1
key2 = value2

[section2]
key3 = value3
"#;
        let result = parse_simple_ini(content);

        assert_eq!(result["section1"]["key1"], "value1");
        assert_eq!(result["section1"]["key2"], "value2");
        assert_eq!(result["section2"]["key3"], "value3");
    }

    #[test]
    fn test_parse_simple_ini_with_comments() {
        let content = r#"
# This is a comment.
[database]
host = localhost # inline comment
; port = 3306
port = 5432
"#;
        let result = parse_simple_ini(content);

        assert_eq!(result["database"]["host"], "localhost");
        assert_eq!(result["database"]["port"], "5432");
    }

    #[test]
    fn test_parse_simple_ini_empty_sections() {
        let content = r#"
[empty_section]

[section_with_data]
key = value
"#;
        let result = parse_simple_ini(content);

        assert!(result.contains_key("empty_section"));
        assert!(result["empty_section"].is_empty());
        assert_eq!(result["section_with_data"]["key"], "value");
    }

    #[test]
    fn test_parse_simple_ini_whitespace_handling() {
        let content = r#"
[section]
  key1  =  value1
key2=value2
"#;
        let result = parse_simple_ini(content);

        assert_eq!(result["section"]["key1"], "value1");
        assert_eq!(result["section"]["key2"], "value2");
    }

    #[test]
    fn test_parse_simple_ini_no_section() {
        let content = r#"
key = value
[section]
key2 = value2
"#;
        let result = parse_simple_ini(content);

        // Ignore key-value pairs before the first section.
        assert!(!result.is_empty());
        assert_eq!(result["section"]["key2"], "value2");
    }

    #[test]
    fn test_parse_simple_ini_duplicate_keys() {
        let content = r#"
[section]
key = value1
key = value2
"#;
        let result = parse_simple_ini(content);

        // A later value should override an earlier value.
        assert_eq!(result["section"]["key"], "value2");
    }

    #[test]
    fn test_parse_simple_ini_empty_content() {
        let content = "";
        let result = parse_simple_ini(content);
        assert!(result.is_empty());
    }

    #[test]
    fn test_parse_simple_ini_only_comments() {
        let content = r#"
# Comment 1
; Comment 2
"#;
        let result = parse_simple_ini(content);
        assert!(result.is_empty());
    }

    #[test]
    fn test_parse_simple_ini_semicolon_comment() {
        let content = r#"
[section]
key1 = value1 ; inline comment
; key2 = ignored
key3 = value3
"#;
        let result = parse_simple_ini(content);

        assert_eq!(result["section"]["key1"], "value1");
        assert!(!result["section"].contains_key("key2"));
        assert_eq!(result["section"]["key3"], "value3");
    }

    #[test]
    fn test_parse_simple_ini_empty_value() {
        let content = r#"
[section]
key1 =
key2 = value2
"#;
        let result = parse_simple_ini(content);

        assert_eq!(result["section"]["key1"], "");
        assert_eq!(result["section"]["key2"], "value2");
    }

    #[test]
    fn test_parse_simple_ini_special_characters() {
        let content = r#"
[section-name_123]
key = value:with:colons
"#;
        let result = parse_simple_ini(content);

        assert!(result.contains_key("section-name_123"));
        assert_eq!(result["section-name_123"]["key"], "value:with:colons");
    }

    #[test]
    fn test_parse_simple_ini_multiple_equals() {
        let content = r#"
[section]
key = value=with=equals
"#;
        let result = parse_simple_ini(content);

        // Split only at the first equals sign.
        assert_eq!(result["section"]["key"], "value=with=equals");
    }
}
