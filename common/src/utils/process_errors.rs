//! Process error handling utilities
//!
//! Provides unified formatting and diagnostics for process startup errors.

use std::io;

/// Formats a service startup error message
///
/// # Parameters
/// - `service_name`: Service name
/// - `port`: The port the service listens on
/// - `error`: The startup failure error
///
/// # Returns
/// A formatted error message string
///
/// # Example
/// ```
/// use std::io;
/// use kunlun_common::utils::format_service_start_error;
///
/// let error = io::Error::new(io::ErrorKind::AddrInUse, "address already in use");
/// let msg = format_service_start_error("kunlun-account", 8080, &error);
/// println!("{}", msg);
/// // Output: Failed to start service 'kunlun-account' | port=8080 | error=address already in use
/// ```
pub fn format_service_start_error(service_name: &str, port: u16, error: &io::Error) -> String {
    format!(
        "Failed to start service '{}' | port={} | error={}",
        service_name, port, error
    )
}

/// Checks whether an error is a port-in-use error
///
/// # Parameters
/// - `error`: I/O error
///
/// # Returns
/// - `true`: The error is a port-in-use error
/// - `false`: Another type of error
///
/// # Example
/// ```
/// use std::io;
/// use kunlun_common::utils::is_port_in_use_error;
///
/// let error1 = io::Error::new(io::ErrorKind::AddrInUse, "Address already in use");
/// assert!(is_port_in_use_error(&error1));
///
/// let error2 = io::Error::new(io::ErrorKind::NotFound, "file not found");
/// assert!(!is_port_in_use_error(&error2));
/// ```
pub fn is_port_in_use_error(error: &io::Error) -> bool {
    let err_str = error.to_string().to_lowercase();
    err_str.contains("address already in use") || err_str.contains("address in use")
}

/// Returns a diagnostic hint message for a port-in-use condition
///
/// # Parameters
/// - `port`: The port number that is in use
///
/// # Returns
/// A hint message containing diagnostic commands
///
/// # Example
/// ```
/// use kunlun_common::utils::get_port_in_use_hint;
///
/// let hint = get_port_in_use_hint(8080);
/// println!("{}", hint);
/// ```
pub fn get_port_in_use_hint(port: u16) -> String {
    format!(
        "Port {} is already in use! Please check whether another process is using this port\n\
         Hint: run 'netstat -tunlp | grep {}' or 'lsof -i :{}'",
        port, port, port
    )
}

/// Complete service startup error handling
///
/// Combines error formatting with diagnostic hints to produce a complete error report.
///
/// # Parameters
/// - `service_name`: Service name
/// - `port`: The port
/// - `error`: The error
///
/// # Returns
/// The complete error message; includes the diagnostic hint when the port is in use
///
/// # Example
/// ```
/// use std::io;
/// use kunlun_common::utils::format_service_error_with_hint;
///
/// let error = io::Error::new(io::ErrorKind::AddrInUse, "address in use");
/// let full_msg = format_service_error_with_hint("gateway", 9000, &error);
/// // The message contains both the error and the diagnostic hint
/// ```
pub fn format_service_error_with_hint(service_name: &str, port: u16, error: &io::Error) -> String {
    let base_msg = format_service_start_error(service_name, port, error);

    if is_port_in_use_error(error) {
        format!("{}\n{}", base_msg, get_port_in_use_hint(port))
    } else {
        base_msg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_service_start_error() {
        let error = io::Error::new(io::ErrorKind::AddrInUse, "address already in use");
        let msg = format_service_start_error("test_service", 8080, &error);

        assert!(msg.contains("test_service"));
        assert!(msg.contains("8080"));
        assert!(msg.contains("Failed to start service"));
    }

    #[test]
    fn test_is_port_in_use_error_positive() {
        let error1 = io::Error::new(io::ErrorKind::AddrInUse, "Address already in use");
        assert!(is_port_in_use_error(&error1));

        let error2 = io::Error::new(io::ErrorKind::AddrInUse, "address in use");
        assert!(is_port_in_use_error(&error2));

        let error3 = io::Error::new(io::ErrorKind::AddrInUse, "ADDRESS ALREADY IN USE");
        assert!(is_port_in_use_error(&error3));
    }

    #[test]
    fn test_is_port_in_use_error_negative() {
        let error1 = io::Error::new(io::ErrorKind::NotFound, "file not found");
        assert!(!is_port_in_use_error(&error1));

        let error2 = io::Error::new(io::ErrorKind::PermissionDenied, "permission denied");
        assert!(!is_port_in_use_error(&error2));

        let error3 = io::Error::new(io::ErrorKind::ConnectionRefused, "connection refused");
        assert!(!is_port_in_use_error(&error3));
    }

    #[test]
    fn test_get_port_in_use_hint() {
        let hint = get_port_in_use_hint(8080);

        assert!(hint.contains("8080"));
        assert!(hint.contains("netstat"));
        assert!(hint.contains("lsof"));
    }

    #[test]
    fn test_format_service_error_with_hint_port_in_use() {
        let error = io::Error::new(io::ErrorKind::AddrInUse, "address in use");
        let full_msg = format_service_error_with_hint("gateway", 9000, &error);

        // Include the base error message.
        assert!(full_msg.contains("gateway"));
        assert!(full_msg.contains("9000"));

        // Include the diagnostic hint.
        assert!(full_msg.contains("netstat"));
        assert!(full_msg.contains("lsof"));
    }

    #[test]
    fn test_format_service_error_with_hint_other_error() {
        let error = io::Error::new(io::ErrorKind::NotFound, "binary not found");
        let full_msg = format_service_error_with_hint("account", 8080, &error);

        // Include only the base error message.
        assert!(full_msg.contains("account"));
        assert!(full_msg.contains("8080"));

        // Do not include the diagnostic hint.
        assert!(!full_msg.contains("netstat"));
        assert!(!full_msg.contains("lsof"));
    }
}
