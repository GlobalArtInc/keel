use keel_guard_agent::{Machine, Seat, System};

#[test]
#[ignore = "needs a login session on a console, as hack/guard-stand/seat.sh opens one"]
fn a_login_session_on_a_console_is_known_to_be_one() {
    let terminal = std::env::var("SEAT_TERMINAL").unwrap();
    let seat = Machine::default().seat(std::process::id()).unwrap();
    assert_eq!(seat, Seat::Console { terminal });
}
