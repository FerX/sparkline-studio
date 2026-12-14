use super::*;
use serde_json::json;

fn read(family: &str, query: &str) -> serde_json::Value {
    json!({"family":family,"query":query,"target":null,"offset":0,"limit":100})
}
fn parse(value: serde_json::Value) -> Result<ChatReply, String> {
    ChatReply::parse(&serde_json::to_vec(&value).unwrap())
}
#[test]
fn read_batches_preserve_legacy_and_admit_independent_one_or_many() {
    let legacy = parse(json!({"message":"","actions":[],"read":read("scene","")})).unwrap();
    assert!(legacy.reads.is_empty());
    assert!(legacy.has_reads());
    assert!(!serde_json::to_value(&legacy)
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("reads"));
    for reads in [
        vec![read("scene", "")],
        vec![read("capabilities", "processing"), read("processing", "")],
    ] {
        let reply = parse(json!({"message":"","actions":[],"read":null,"reads":reads})).unwrap();
        assert!(reply.has_reads());
        assert_eq!(reply.read_requests().count(), reads.len());
    }
    let empty = parse(json!({"message":"Done","actions":[],"read":null,"reads":[]})).unwrap();
    assert!(!empty.has_reads());
    assert!(parse(json!({"message":"","actions":[],"read":null,"reads":[]})).is_err());
}
#[test]
fn read_batches_reject_mixed_duplicate_invalid_or_media_requests() {
    let base = json!({"message":"Read","actions":[],"operations":[],"read":null,"reads":[read("processing","")]});
    let mut invalid = base.clone();
    invalid["read"] = read("scene", "");
    assert!(parse(invalid).is_err());
    let mut invalid = base.clone();
    invalid["reads"] = json!([read("processing", ""), read("processing", "")]);
    assert!(parse(invalid).is_err());
    let mut invalid = base.clone();
    invalid["reads"][0]["limit"] = json!(0);
    assert!(parse(invalid).unwrap_err().contains("item 0"));
    let mut invalid = base.clone();
    invalid["reads"][0]["unknown"] = json!(true);
    assert!(parse(invalid).is_err());
    let mut invalid = base.clone();
    invalid["reads"][0]["family"] = json!("invented");
    assert!(parse(invalid).is_err());
    let mut invalid = base.clone();
    invalid["reads"][0] = read("visual_preview", "");
    assert!(parse(invalid).unwrap_err().contains("standalone"));
    let mut invalid = base.clone();
    invalid["actions"] = json!([{"kind":"delete","object_ids":[1]}]);
    assert!(parse(invalid).is_err());
    let mut invalid = base.clone();
    invalid["operations"] = json!([{"kind":"activate_page","page":0}]);
    assert!(parse(invalid).is_err());
    let mut invalid = base.clone();
    invalid["python"] = json!({"sdk_version":1,"title":"Draft","source":"app.rectangles([])"});
    assert!(parse(invalid).is_err());
    let mut invalid = base.clone();
    invalid["task"] = json!({"kind":"begin","goal":"Read","constraints":[],"steps":[{"title":"Inspect","expected_result":"Observed","depends_on":[]}]});
    assert!(parse(invalid).is_err());
}
