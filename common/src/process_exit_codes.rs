//! Process exit code interface.
//!
//! Provides a standard `exit_code()` interface for each service's top-level error type,
//! allowing `main()` to use `std::process::exit(err.exit_code())` instead of an implicit
//! anyhow debug print.
//!
//! ## Design notes
//!
//! - **Stable trait**: callers in `main` depend on the `exit_code() -> i32` signature.
//! - **Service-specific code mapping**: each service assigns its own distinct exit codes.
//! - **Standard library only**: any error type can implement it without anyhow or thiserror.

/// Exit code interface for top-level error types.
pub trait ExitCodeProvider {
    /// Corresponding process exit code; success uses zero and errors return at least one.
    fn exit_code(&self) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simple enum with three variants mapped to distinct exit codes.
    #[derive(Debug)]
    enum DummyError {
        Bad,
        Worse,
        Catastrophic,
    }

    impl ExitCodeProvider for DummyError {
        fn exit_code(&self) -> i32 {
            match self {
                DummyError::Bad => 2,
                DummyError::Worse => 3,
                DummyError::Catastrophic => 4,
            }
        }
    }

    #[test]
    fn exit_code_returns_distinct_values_per_variant() {
        assert_eq!(DummyError::Bad.exit_code(), 2);
        assert_eq!(DummyError::Worse.exit_code(), 3);
        assert_eq!(DummyError::Catastrophic.exit_code(), 4);
    }

    #[test]
    fn exit_code_is_object_safe_via_trait_object() {
        let e: Box<dyn ExitCodeProvider> = Box::new(DummyError::Worse);
        assert_eq!(e.exit_code(), 3);
    }

    #[test]
    fn exit_code_can_be_called_repeatedly_with_consistent_result() {
        let e = DummyError::Bad;
        let a = e.exit_code();
        let b = e.exit_code();
        assert_eq!(a, b);
    }

    #[test]
    fn exit_code_can_be_called_through_reference() {
        let e = DummyError::Catastrophic;
        let r: &dyn ExitCodeProvider = &e;
        assert_eq!(r.exit_code(), 4);
    }
}
