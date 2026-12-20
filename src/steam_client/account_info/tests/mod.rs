use super::*;

#[test]
fn facts_belong_to_one_account() {
    let mut info = CMsgClientAccountInfo::new();
    info.set_is_phone_verified(true);
    info.set_two_factor_state(1);
    let facts = AccountFacts::from(&info);
    assert!(facts.phone_verified && facts.two_factor);
    assert!(!facts.phone_identifying && !facts.phone_needs_verification);
    remember(7, facts);
    assert_eq!(account_facts(7), Some(facts));
    assert_eq!(account_facts(8), None);
    // Email Steam Guard is not 2FA.
    info.set_two_factor_state(2);
    assert!(!AccountFacts::from(&info).two_factor);
}
