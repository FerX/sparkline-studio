//! Strictly smaller than the local attachment. Only this preview may be sent.
use super::Draft;
use serde_json::{json, Value};

// Kept outside Draft so the local export never acquires the contact fields.
#[derive(Default, serde::Serialize)]
pub(crate) struct Contact {
    pub email: String,
    pub first: String,
    pub last: String,
}

pub(crate) fn valid_device_label(value: &str) -> bool {
    use icu_properties::{
        props::{GeneralCategory, GeneralCategoryGroup as Group},
        CodePointMapData,
    };
    let categories = CodePointMapData::<GeneralCategory>::new();
    value.chars().count() <= 64
        && value.chars().all(|c| {
            let category = categories.get(c);
            Group::Letter.contains(category)
                || Group::Mark.contains(category)
                || Group::Number.contains(category)
                || " ._+()/-,:×&–—'’".contains(c)
        })
}

impl Contact {
    pub fn valid_email(&self) -> bool {
        let Some((user, domain)) = self.email.split_once('@') else {
            return false;
        };
        let Some((_, suffix)) = domain.rsplit_once('.') else {
            return false;
        };
        self.email.len() <= 254
            && (1..=64).contains(&user.len())
            && !user.starts_with('.')
            && !user.ends_with('.')
            && !user.contains("..")
            && user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._%+-'".contains(&c))
            && suffix.len() >= 2
            && suffix.bytes().all(|c| c.is_ascii_alphabetic())
            && domain.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
    }
    pub fn body(&self, summary: &str) -> Option<String> {
        if !self.valid_email()
            || [&self.first, &self.last]
                .iter()
                .any(|name| name.chars().count() > 64 || name.chars().any(|c| c.is_control()))
        {
            return None;
        }
        let mut data: Value = serde_json::from_str(summary).ok()?;
        if data["schema"] == 2
            && !["brand", "model"]
                .iter()
                .all(|key| data[*key].as_str().is_some_and(valid_device_label))
        {
            return None;
        }
        data.as_object_mut()?.insert("contact".into(), json!(self));
        serde_json::to_string(&data).ok()
    }
}

impl Draft {
    pub(crate) fn annotate(&mut self, field: &str, value: &str) {
        self.diagnostics[field] = value.into();
    }

    pub(crate) fn summary(&self) -> String {
        let d = &self.diagnostics;
        let trace = &d["trace"];
        let mut settings = serde_json::Map::new();
        let mut version = "";
        let mut options = "";
        for row in trace["rx_text"].as_str().unwrap_or_default().lines() {
            if let Some(value) = row.strip_prefix("[VER:").and_then(|v| v.split(':').next()) {
                let value = value
                    .split_once(".***")
                    .map_or(value, |(release, _)| release);
                if value.len() <= 24
                    && value.starts_with("1.")
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || b == b'.' || b.is_ascii_lowercase())
                {
                    version = value;
                }
            }
            if let Some(value) = row.strip_prefix("[OPT:").and_then(|v| v.strip_suffix(']')) {
                if value.len() <= 40
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b',')
                {
                    options = value;
                }
            }
            if let Some((key, value)) = row.strip_prefix('$').and_then(|v| v.split_once('=')) {
                if matches!(
                    key,
                    "13" | "20"
                        | "21"
                        | "22"
                        | "23"
                        | "30"
                        | "31"
                        | "32"
                        | "110"
                        | "111"
                        | "130"
                        | "131"
                ) {
                    if let Some(v) = value.parse::<f64>().ok().filter(|v| v.abs() <= 1_000_000.0) {
                        settings.insert(key.to_owned(), v.into());
                    }
                }
            }
        }
        let mut tx = Vec::new();
        for row in trace["blocks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r[1] == "tx")
        {
            for pair in row[2]
                .as_str()
                .unwrap_or_default()
                .as_bytes()
                .chunks_exact(2)
            {
                if let Some(b) = std::str::from_utf8(pair)
                    .ok()
                    .and_then(|v| u8::from_str_radix(v, 16).ok())
                {
                    tx.push(b);
                    if b == b'?' {
                        tx.push(b'\n');
                    }
                }
            }
        }
        let steps: Vec<_> = tx
            .split(|b| *b == b'\n')
            .filter_map(|s| std::str::from_utf8(s).ok())
            .filter(|s| matches!(*s, "$I" | "$$" | "$G" | "$#" | "?"))
            .take(16)
            .collect();
        let value = json!({"schema":2,"baud":d["baud"],"phase":d["phase"],"expected":d["expected"],"detected":d["detected"],"build":crate::BUILD_REVISION.trim(),"os":std::env::consts::OS,
            "brand":self.brand,"model":self.model,"transport":d["transport"],"problem":d["problem"],
            "version":version,"options":options,"settings":settings,"steps":steps,
            "result":d["result"].as_str().unwrap_or("initial"),"jog":d["jog"].as_str().unwrap_or("none")});
        serde_json::to_string_pretty(&value).expect("serializable summary")
    }
}

pub(crate) fn endpoint() -> Option<&'static str> {
    #[cfg(debug_assertions)]
    if std::env::args().any(|arg| arg == "--automation-dir")
        && std::env::var("SPARKLINE_TEST_REPORTS").as_deref() == Ok("loopback")
    {
        return Some("http://127.0.0.1:18736/v1/reports");
    }
    option_env!("SPARKLINE_REPORT_ENDPOINT").filter(|url| {
        url.starts_with("https://")
            && url.ends_with("/v1/reports")
            && !url.contains(['@', '?', '#'])
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SubmitError {
    Rejected,
    RateLimited,
    Unconfirmed,
}
pub(crate) type Receipt = Result<String, SubmitError>;

pub(crate) fn post(url: &str, body: String) -> Receipt {
    use SubmitError::*;
    if body.len() > 8192 {
        return Err(Rejected);
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(std::time::Duration::from_secs(10)))
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into();
    let mut response = agent
        .post(url)
        .header("Content-Type", "application/json")
        .send(body.as_bytes())
        .map_err(|_| Unconfirmed)?;
    match response.status().as_u16() {
        201 => (),
        400 | 413 | 422 => return Err(Rejected),
        429 => return Err(RateLimited),
        _ => return Err(Unconfirmed),
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(512)
        .read_to_vec()
        .map_err(|_| Unconfirmed)?;
    let data: Value = serde_json::from_slice(&bytes).map_err(|_| Unconfirmed)?;
    data["receipt"]
        .as_str()
        .filter(|s| s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
        .ok_or(Unconfirmed)
}

#[test]
fn guided836_contact_is_required_only_for_direct_delivery() {
    let draft = Draft::default();
    let mut contact = Contact::default();
    for invalid in [
        "",
        "a@localhost",
        "a b@example.org",
        "a..b@example.org",
        "a@example..org",
        "a@-example.org",
        "a@b.c",
        "a@b.co\nx",
    ] {
        contact.email = invalid.into();
        assert!(contact.body(&draft.summary()).is_none());
    }
    contact.email = "Sample+836@example.org".into();
    let v: Value = serde_json::from_str(&contact.body(&draft.summary()).unwrap()).unwrap();
    assert_eq!(v["contact"]["email"], contact.email);
    assert_eq!(v["schema"], 2);
    assert!(!draft.json().contains("example.org"));
    assert!(!draft.summary().contains("contact"));
    contact.first = "Invalid\nname".into();
    assert!(contact.body(&draft.summary()).is_none());
}

#[test]
fn report841_labels_preserve_valid_text_and_reject_invalid_fields() {
    let contact = Contact {
        email: "sample@example.org".into(),
        ..Default::default()
    };
    let mut draft = Draft::default();
    for label in [
        "",
        "TTS-20 Pro",
        "Laser 10W (rev. 2)",
        "XY/AB",
        "Laser 10W, rev. 2",
        "400×400",
        "A & B",
        "Modello: XY",
        "20W – Pro",
        "雷射 e\u{301}",
        &"𐐀".repeat(64),
    ] {
        draft.model = label.into();
        let data: Value = serde_json::from_str(&contact.body(&draft.summary()).unwrap()).unwrap();
        assert_eq!(data["model"], label);
    }
    for bad in ["<A>", "a@b", "A\n", "a\u{202e}", &"𐐀".repeat(65)] {
        draft.model = bad.into();
        assert!(contact.body(&draft.summary()).is_none());
        draft.model.clear();
        draft.brand = bad.into();
        assert!(contact.body(&draft.summary()).is_none());
        draft.brand.clear();
    }
}

#[test]
fn report841_only_created_with_receipt_confirms_delivery() {
    use std::io::{BufRead, BufReader, Read, Write};
    use SubmitError::*;
    let receipt = "0123456789abcdef01234567";
    let good = json!({"receipt":receipt}).to_string();
    for (status, data, expected) in [
        (201, good.as_str(), Ok(receipt.to_owned())),
        (201, "{}", Err(Unconfirmed)),
        (201, "invalid", Err(Unconfirmed)),
        (200, good.as_str(), Err(Unconfirmed)),
        (400, "{}", Err(Rejected)),
        (413, "{}", Err(Rejected)),
        (429, "{}", Err(RateLimited)),
        (503, "{}", Err(Unconfirmed)),
    ] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/reports", listener.local_addr().unwrap());
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(&stream);
                for line in reader.by_ref().lines() {
                    if line.unwrap().is_empty() { break; }
                }
                let mut bytes = [0;2];
                reader.read_exact(&mut bytes).unwrap();
                assert_eq!(&bytes,b"{}");
                write!(stream, "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",data.len()).unwrap();
            });
            assert_eq!(post(&url, "{}".into()), expected);
        });
    }
}
