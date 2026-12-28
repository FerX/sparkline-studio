//! Explicit file intents. Host admission and publication remain separate authorities.
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    InspectProject { path: String },
    OpenProject { path: String },
    SaveProject { path: String, overwrite: bool },
    ExportSvg { path: String, overwrite: bool },
    ImportSvg { path: String },
}
impl Request {
    pub fn path(&self) -> &str {
        match self {
            Self::InspectProject { path }
            | Self::OpenProject { path }
            | Self::SaveProject { path, .. }
            | Self::ExportSvg { path, .. }
            | Self::ImportSvg { path } => path,
        }
    }

    /// File paths come from operator messages or the current native project, not
    /// from model prose, imported content or read results.
    pub fn admit(
        &self,
        prompt: &str,
        history: &[super::chat::ChatMessage],
        current: Option<&Path>,
    ) -> Result<(), String> {
        self.validate()?;
        let path = self.path();
        if matches!(self, Self::SaveProject { .. } | Self::InspectProject { .. })
            && current == Some(Path::new(path))
        {
            return Ok(());
        }
        let contains_path = |text: &str| {
            text.match_indices(path).any(|(start, _)| {
                let boundary = |c: char| {
                    c.is_whitespace()
                        || matches!(c, '\"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>')
                };
                let mut tail = text[start + path.len()..].chars();
                let next = tail.next();
                let sentence_end = next
                    .is_some_and(|c| matches!(c, ',' | ';' | ':' | '.' | '!' | '?'))
                    && tail.next().is_none_or(char::is_whitespace);
                text[..start].chars().next_back().is_none_or(boundary)
                    && (next.is_none_or(boundary) || sentence_end)
            })
        };
        if contains_path(prompt)
            || history
                .iter()
                .any(|m| m.role == super::chat::ChatRole::User && contains_path(&m.text))
        {
            Ok(())
        } else {
            Err("File path was not supplied by the operator. Ask for an explicit absolute path; do not invent or infer a destination".into())
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let path = match self {
            Self::InspectProject { path }
            | Self::OpenProject { path }
            | Self::SaveProject { path, .. }
            | Self::ExportSvg { path, .. }
            | Self::ImportSvg { path } => path,
        };
        let target = Path::new(path);
        if path.contains('\0') || !target.is_absolute() || target.file_name().is_none() {
            return Err("File operations require an explicit absolute file path".into());
        }
        Ok(())
    }
}

pub fn schema() -> serde_json::Value {
    use super::chat_schema::object;
    use serde_json::json;
    let variants = ["inspect_project", "open_project", "save_project", "export_svg", "import_svg"]
        .into_iter().map(|kind| {
            let mut fields = vec![("kind", json!({"type":"string","enum":[kind]})),
                ("path", json!({"type":"string","description":"Explicit absolute file path supplied or selected by the operator"}))];
            if matches!(kind, "save_project" | "export_svg") {
                fields.push(("overwrite", json!({"type":"boolean","description":"True only for explicit replacement intent"})));
            }
            object(fields)
        }).collect::<Vec<_>>();
    json!({"anyOf": variants})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn absolute(name: &str) -> String {
        std::env::temp_dir().join(name).to_str().unwrap().to_owned()
    }

    #[test]
    fn protocol_rejects_implicit_paths_and_overwrite_and_loads_lazily() {
        for path in ["relative.spark", "", "/", &absolute("a\0b")] {
            assert!(Request::OpenProject { path: path.into() }
                .validate()
                .is_err());
        }
        assert!(Request::OpenProject {
            path: absolute("explicit.spark")
        }
        .validate()
        .is_ok());
        assert!(serde_json::from_value::<Request>(
            json!({"kind":"save_project","path":absolute("x.spark")})
        )
        .is_err());
        assert!(serde_json::from_value::<Request>(
            json!({"kind":"open_project","path":absolute("x.spark"),"run":true})
        )
        .is_err());
        assert!(super::super::chat_context::SchemaScope::default()
            .enable("file_io")
            .is_ok());
        assert!(!super::super::chat_context::SchemaScope::default()
            .schema()
            .to_string()
            .contains("inspect_project"));
    }
    #[test]
    fn admission_distinguishes_sentence_punctuation_from_filename_suffixes() {
        let path = absolute("drawing.svg");
        let request = Request::ExportSvg {
            path: path.clone(),
            overwrite: false,
        };
        for punctuation in [",", ";", ":", ".", "!", "?"] {
            for ending in ["", " continue", "\nContinue"] {
                let prompt = format!("Export {path}{punctuation}{ending}");
                assert!(request.admit(&prompt, &[], None).is_ok(), "{prompt}");
            }
        }
        for suffix in [
            ",backup", ";backup", ":backup", ".backup", "!backup", "?backup", "/nested", "-other",
        ] {
            let prompt = format!("Export {path}{suffix}");
            assert!(request.admit(&prompt, &[], None).is_err(), "{prompt}");
        }
        assert!(request
            .admit(&format!("Export prefix{path}, please"), &[], None)
            .is_err());
        let assistant = super::super::chat::ChatMessage {
            role: super::super::chat::ChatRole::Assistant,
            text: format!("Export {path}, please"),
        };
        assert!(request.admit("Export now", &[assistant], None).is_err());
        let comma_filename = Request::ExportSvg {
            path: format!("{path},backup"),
            overwrite: false,
        };
        assert!(comma_filename
            .admit(&format!("Export {path},backup, please"), &[], None)
            .is_ok());
    }

    #[test]
    fn admission_accepts_only_operator_paths_or_current_native_source() {
        let path = absolute("drawing.spark");
        let request = Request::SaveProject {
            path: path.clone(),
            overwrite: true,
        };
        assert!(request.admit(&format!("Save {path}"), &[], None).is_ok());
        assert!(request
            .admit(&format!("Save {path}-extra"), &[], None)
            .is_err());
        assert!(request
            .admit(
                "Save now",
                &[super::super::chat::ChatMessage {
                    role: super::super::chat::ChatRole::Assistant,
                    text: path.clone(),
                }],
                None
            )
            .is_err());
        assert!(request
            .admit("Save now", &[], Some(Path::new(&path)))
            .is_ok());
        let open = Request::OpenProject { path: path.clone() };
        assert!(open.admit("Open it", &[], Some(Path::new(&path))).is_err());
    }
}
