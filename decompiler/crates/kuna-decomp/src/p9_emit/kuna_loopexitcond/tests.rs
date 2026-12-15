use super::*;

#[test]
fn option_parses_every_value() {
    assert_eq!(OptionLoopExitCond.apply("on").unwrap().0, LoopExitCond::On);
    assert_eq!(OptionLoopExitCond.apply("tail").unwrap().0, LoopExitCond::Tail);
    assert_eq!(OptionLoopExitCond.apply("calltail").unwrap().0, LoopExitCond::CallTail);
    assert_eq!(OptionLoopExitCond.apply("").unwrap().0, LoopExitCond::CallTail);
    assert_eq!(OptionLoopExitCond.apply("alltail").unwrap().0, LoopExitCond::AllTail);
    assert_eq!(OptionLoopExitCond.apply("off").unwrap().0, LoopExitCond::Off);
    assert!(OptionLoopExitCond.apply("maybe").is_err());
}

#[test]
fn default_is_calltail() {
    assert_eq!(LoopExitCond::default(), LoopExitCond::CallTail);
    assert_eq!(crate::printc::PrintCOptions::new().loop_exit_cond, LoopExitCond::CallTail);
}
