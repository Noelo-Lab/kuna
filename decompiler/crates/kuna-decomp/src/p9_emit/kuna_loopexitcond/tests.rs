use super::*;

#[test]
fn option_parses_on_and_off() {
    assert_eq!(OptionLoopExitCond.apply("on").unwrap().0, LoopExitCond::On);
    assert_eq!(OptionLoopExitCond.apply("").unwrap().0, LoopExitCond::On);
    assert_eq!(OptionLoopExitCond.apply("off").unwrap().0, LoopExitCond::Off);
    assert!(OptionLoopExitCond.apply("maybe").is_err());
}

#[test]
fn default_is_on() {
    assert_eq!(LoopExitCond::default(), LoopExitCond::On);
    assert_eq!(crate::printc::PrintCOptions::new().loop_exit_cond, LoopExitCond::On);
}
