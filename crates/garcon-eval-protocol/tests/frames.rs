use garcon_eval_protocol::*;

#[test]
fn strict_packets() {
    for malformed in [
        r#"{"kind":"end","extra":1}"#,
        r#"{"kind":"end"}{}"#,
        r#"{"kind":"reply","call":1,"value":{"kind":"data","value":{"a":0,"\u0061":2}}}"#,
    ] {
        assert!(decode::<Command>(malformed.as_bytes(), FRAME_LIMIT).is_err());
    }
    let end = Command::End {};
    let body = encode(&end, FRAME_LIMIT).unwrap();
    assert_eq!(decode::<Command>(&body, body.len()), Ok(end.clone()));
    assert!(decode::<Command>(&body, body.len() - 1).is_err());
    assert!(encode(&end, body.len() - 1).is_err());
}
