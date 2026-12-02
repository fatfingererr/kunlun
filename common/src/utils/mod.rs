//! Common utilities: bind address handling, binary path resolution, one-shot file writes, persistence envelope framing, process error hints, range offsets, and service readiness waiting.

pub mod addr_helpers;
pub mod binary_paths;
pub mod fs_oneshot;
pub mod persistence_envelope;
pub mod process_errors;
pub mod range_offset;
#[cfg(feature = "http")]
pub mod service_health;

pub use binary_paths::{check_multiple_binaries, check_service_binary_exists, get_service_binary_path};
pub use process_errors::{
    format_service_error_with_hint, format_service_start_error, get_port_in_use_hint, is_port_in_use_error,
};
#[cfg(feature = "http")]
pub use service_health::{is_service_ready, wait_services_ready, wait_single_service_ready, HealthCheckConfig};
