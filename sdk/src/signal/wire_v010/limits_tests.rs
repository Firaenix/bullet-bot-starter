use rstest::rstest;
use serde_json::{Value, json};

use super::{Descriptor, MAX_HEADERS, MAX_SECRETS, Manifest, decode_needs};

type Decode = fn(&str) -> Result<(), String>;

#[rstest]
#[case::headers(MAX_HEADERS, "/0/http/headers", json!(["x-example", "value"]))]
#[case::auth(MAX_SECRETS, "/0/http/auth", json!({"secret":"key","header":"X-Key","prefix":""}))]
#[case::choices(128, "/settings/0/kind/choice", json!("option"))]
#[case::manifest_slots(MAX_SECRETS, "/secrets", json!("slot"))]
fn a_wire_list_refuses_the_first_extra_entry_before_decoding_it(
    #[case] limit: usize,
    #[case] path: &str,
    #[case] item: Value,
) -> Result<(), String> {
    let manifest = json!({
        "name":"demo", "version":"0.1.0", "allowed_hosts":[], "secrets":[], "default_interval_secs":60
    });
    let (mut value, read): (Value, Decode) = match path {
        "/secrets" => (manifest, |text| Manifest::decode(text).map(drop)),
        "/settings/0/kind/choice" => {
            let mut description = manifest;
            description["summary"] = json!("Settings test");
            description["settings"] = json!([{
                "path":"kind", "kind":{"choice":[]}, "default":"0",
                "guarded":{"min":null,"max":null}, "hard":{"min":null,"max":null},
                "help":"A choice", "tier":"tune", "loosening":"none", "required":false
            }]);
            (description, |text| Descriptor::decode(text).map(drop))
        }
        _ => (
            json!([{"http":{
                "method":"get", "url":"https://example.com", "headers":[], "body":null, "auth":[]
            }}]),
            |text| decode_needs(text).map(drop),
        ),
    };
    let list_at = |value: &mut Value, extra: bool| {
        let list =
            value.pointer_mut(path).and_then(Value::as_array_mut).ok_or("test array is missing")?;
        list.resize(limit, item.clone());
        if extra {
            list.push(Value::Bool(false));
        }
        Ok::<(), String>(())
    };
    list_at(&mut value, false)?;
    read(&value.to_string())?;
    list_at(&mut value, true)?;
    assert!(
        read(&value.to_string())
            .is_err_and(|error| error.contains(&format!("more than {limit} entries")))
    );
    Ok(())
}
