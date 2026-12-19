use super::*;

const LINK: &str = "aa000000000000000000000000000000";
const TARGET: &str = "bb000000000000000000000000000000";
const HOST: &str = "a123456789012345678901234567890123456789012345678901234567890123";
const VIEW: &str = "b123456789012345678901234567890123456789012345678901234567890123";

fn call(rooms: &mut Rooms, now: Instant, side: Side, action: Value) -> Result<Value> {
    let grant = Grant {
        lead: "control-fixture".into(),
        side,
        stamp: "public".into(),
        stream: None,
    };
    let key = if side == Side::Worker { HOST } else { VIEW };
    transact(
        rooms,
        Call {
            grant: &grant,
            key: key.into(),
            link: LINK.into(),
            files: false,
            now,
        },
        serde_json::from_value(action).unwrap(),
    )
}

fn open(direct: bool, files: bool) -> Value {
    json!({"op":"open","target":TARGET,"files":files,"direct":direct})
}

fn join(files: bool) -> Value {
    json!({"op":"join","host":HOST,"files":files})
}

fn send(seq: u32) -> Value {
    json!({"op":"exchange","packet":{"seq":seq,"body":"e".repeat(80)}})
}

fn poll() -> Value {
    json!({"op":"exchange"})
}

fn connected(now: Instant, direct: bool) -> Rooms {
    let mut rooms = Rooms::new();
    call(&mut rooms, now, Side::Worker, open(direct, false)).unwrap();
    call(&mut rooms, now, Side::Sender, join(false)).unwrap();
    let one = call(
        &mut rooms,
        now,
        Side::Sender,
        json!({"op":"confirm","peer":HOST}),
    )
    .unwrap();
    assert_eq!(one["active"], false);
    assert!(call(&mut rooms, now, Side::Sender, send(1)).is_err());
    assert!(call(&mut rooms, now, Side::Worker, send(1)).is_err());
    let both = call(
        &mut rooms,
        now,
        Side::Worker,
        json!({"op":"confirm","peer":VIEW}),
    )
    .unwrap();
    assert_eq!(both["active"], true);
    rooms
}

#[test]
fn neither_participant_can_open_for_the_other_or_expand_the_grant() {
    let mut rooms = Rooms::new();
    let now = Instant::now();
    assert!(call(&mut rooms, now, Side::Sender, open(false, false)).is_err());
    assert!(call(&mut rooms, now, Side::Worker, open(false, true)).is_err());
    call(&mut rooms, now, Side::Worker, open(false, false)).unwrap();
    assert!(call(&mut rooms, now, Side::Worker, open(false, false)).is_err());
    assert!(call(&mut rooms, now, Side::Worker, join(false)).is_err());
    assert!(call(&mut rooms, now, Side::Sender, join(true)).is_err());
    assert!(
        call(
            &mut rooms,
            now,
            Side::Worker,
            json!({"op":"confirm","peer":VIEW})
        )
        .is_err()
    );
    let joined = call(&mut rooms, now, Side::Sender, join(false)).unwrap();
    assert_eq!(joined["files"], false);
    assert!(call(&mut rooms, now, Side::Sender, join(false)).is_err());
    assert!(
        call(
            &mut rooms,
            now,
            Side::Worker,
            json!({"op":"confirm","peer":HOST})
        )
        .is_err()
    );
}

#[test]
fn consumes_once_and_never_builds_an_input_backlog() {
    let now = Instant::now();
    let mut rooms = connected(now, false);
    call(&mut rooms, now, Side::Sender, send(1)).unwrap();
    assert!(call(&mut rooms, now, Side::Sender, send(2)).is_err());
    let first = call(&mut rooms, now, Side::Worker, send(1)).unwrap();
    assert_eq!(first["packet"]["seq"], 1);
    assert!(call(&mut rooms, now, Side::Worker, poll()).unwrap()["packet"].is_null());
    assert!(call(&mut rooms, now, Side::Sender, send(1)).is_err());
    assert!(call(&mut rooms, now, Side::Sender, send(3)).is_err());
    let second = call(&mut rooms, now, Side::Sender, send(2)).unwrap();
    assert_eq!(second["packet"]["seq"], 1);
    assert_eq!(second["pending"], true);
    call(&mut rooms, now, Side::Worker, json!({"op":"close"})).unwrap();
    assert!(rooms.is_empty());
    assert!(call(&mut rooms, now, Side::Worker, poll()).is_err());
}

#[test]
fn stale_peers_or_reused_keys_cannot_restore_control() {
    let now = Instant::now();
    let mut rooms = connected(now, false);
    let grant = Grant {
        lead: "control-fixture".into(),
        side: Side::Worker,
        stamp: "public".into(),
        stream: None,
    };
    for (key, link) in [(VIEW, LINK), (HOST, TARGET)] {
        assert!(
            transact(
                &mut rooms,
                Call {
                    grant: &grant,
                    key: key.into(),
                    link: link.into(),
                    files: false,
                    now
                },
                Action::Close {}
            )
            .is_err()
        );
    }
    call(&mut rooms, now + LIVE / 2, Side::Worker, poll()).unwrap();
    assert!(call(&mut rooms, now + LIVE, Side::Sender, send(1)).is_err());
    assert!(call(&mut rooms, now + LIVE, Side::Worker, poll()).is_err());
}

#[test]
fn a_direct_session_cannot_be_silently_relayed() {
    let now = Instant::now();
    let mut rooms = connected(now, true);
    assert!(call(&mut rooms, now, Side::Sender, send(1)).is_err());
    assert!(call(&mut rooms, now, Side::Worker, send(1)).is_err());
    assert_eq!(
        call(&mut rooms, now, Side::Worker, poll()).unwrap()["direct"],
        true
    );
}

#[test]
fn confirmation_window_and_absolute_duration_are_bounded() {
    let now = Instant::now();
    let mut rooms = connected(now, false);
    let room = rooms.get_mut("public").unwrap();
    room.host.seen = now + DURATION;
    room.viewer.as_mut().unwrap().seen = now + DURATION;
    assert!(room.expired(now + DURATION));
    room.host.confirmed = false;
    assert!(room.expired(now + PAIR));
    assert!(!room.expired(now + PAIR - Duration::from_millis(1)));
}

#[test]
fn strict_envelopes_do_not_accept_commands_or_unknown_fields() {
    for text in [
        r#"{"op":"list","project":"other"}"#,
        r#"{"op":"control","action":{"op":"terminal","command":"ignored"}}"#,
    ] {
        assert!(serde_json::from_str::<Command>(text).is_err());
    }
    assert!(serde_json::from_str::<Action>(r#"{"op":"exchange","text":"unsealed"}"#).is_err());
    let now = Instant::now();
    let mut rooms = connected(now, false);
    for body in [
        "!".repeat(100),
        "a".repeat(VIEW_LIMIT + 2),
        "a".repeat(58),
        "a".repeat(61),
        "A".repeat(66),
        "_".repeat(60),
    ] {
        assert!(
            call(
                &mut rooms,
                now,
                Side::Sender,
                json!({"op":"exchange","packet":{"seq":1,"body":body}})
            )
            .is_err()
        );
    }
    call(&mut rooms, now, Side::Sender, send(1)).unwrap();
}
