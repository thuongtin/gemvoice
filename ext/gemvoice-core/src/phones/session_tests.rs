use super::*;

fn view(phase: Phase) -> PhoneView {
    PhoneView { current: true, phase, live: true, live_text: "xin".into(), message: None, error: None, result: None }
}

#[test]
fn a_running_dictation_reports_its_state() {
    let (message, ended) = report(&view(Phase::Recording));
    assert!(!ended);
    assert_eq!(
        message,
        ServerMessage::State { phase: "recording".into(), live: true, text: "xin".into(), message: None }
    );
}

#[test]
fn an_ended_dictation_reports_its_result() {
    let done = PhoneView { result: Some("xin chao".into()), message: Some("Pasted".into()), ..view(Phase::Idle) };
    assert_eq!(
        report(&done),
        (ServerMessage::Result { text: "xin chao".into(), message: Some("Pasted".into()), ok: true }, true)
    );
    let failed = PhoneView { error: Some("No speech".into()), message: Some("x".into()), ..view(Phase::Error) };
    assert_eq!(
        report(&failed),
        (ServerMessage::Result { text: String::new(), message: Some("No speech".into()), ok: false }, true)
    );
    let replaced = PhoneView { current: false, ..view(Phase::Recording) };
    assert!(report(&replaced).1, "another dictation took over");
}
