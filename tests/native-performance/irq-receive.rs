#[path = "../../nanami/src/nanami_core/alpha/irq_receive.rs"]
mod irq_receive;

#[test]
fn retry_error_retains_its_abi_value() {
    assert_eq!(a9n_abi::CapabilityError::TryAgain as usize, 7);
    assert!(matches!(
        a9n_abi::convert_capability_result(0, 7),
        Err(a9n_abi::CapabilityError::TryAgain)
    ));
}
