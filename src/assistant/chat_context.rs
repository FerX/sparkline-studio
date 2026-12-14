//! Content-free context accounting. Provider counts and local estimates stay distinct.
mod shared_schema;
mod stable_context;
use super::chat::ConnectionKind;
use serde_json::Value;
pub(crate) use stable_context::serialize_context;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq)]
pub struct SchemaScope {
    families: BTreeSet<String>,
}
impl Default for SchemaScope {
    fn default() -> Self {
        Self {
            families: BTreeSet::from(["artwork".into()]),
        }
    }
}
impl SchemaScope {
    pub fn probe() -> Self {
        Self {
            families: BTreeSet::new(),
        }
    }
    pub fn instructions(&self) -> String {
        if self.families.is_empty() {
            format!("Connection test only. Reply with strict JSON matching {}. Do not read files, run tools, change documents or operate machines.",self.schema())
        } else {
            super::chat_schema::system_instructions_for(&self.schema())
        }
    }
    pub fn all() -> Self {
        Self {
            families: super::application::capabilities::FAMILIES
                .iter()
                .filter(|f| f.available)
                .map(|f| f.name.to_owned())
                .collect(),
        }
    }
    pub fn enable(&mut self, family: &str) -> Result<(), String> {
        if !super::application::capabilities::get(family).is_some_and(|f| f.available) {
            return Err("Unknown capability family".into());
        }
        self.families.insert(family.into());
        Ok(())
    }
    pub fn schema(&self) -> Value {
        let mut schema = self.projected_schema();
        shared_schema::compact(&mut schema);
        schema
    }

    fn projected_schema(&self) -> Value {
        if self.families.is_empty() {
            return super::chat_schema::object(vec![
                ("message", serde_json::json!({"type":"string"})),
                ("actions", serde_json::json!({"type":"array","maxItems":0})),
                (
                    "operations",
                    serde_json::json!({"type":"array","maxItems":0}),
                ),
                ("read", serde_json::json!({"type":"null"})),
                ("reads", serde_json::json!({"type":"array","maxItems":0})),
            ]);
        }
        let mut schema = super::chat_schema::reply_schema();
        if !self.families.contains("python") {
            schema["properties"]["python"] = serde_json::json!({"type":"null"});
        }
        if !self.families.contains("planning") {
            schema["properties"]["task"] = serde_json::json!({"type":"null"});
        }

        if !self.families.contains("symbols") {
            schema["properties"]["symbol_choices"] =
                serde_json::json!({"type":"array","maxItems":0});
        }
        // Artwork actions are used both alone and in mixed batches. Describe them once.
        let artwork = schema["properties"]["actions"].clone();
        schema["$defs"]["artwork_actions"] = artwork;
        if self.families.contains("content") {
            schema["$defs"]["code_spec"] = super::application::schema::code_spec_schema();
        }
        if self.families.contains("series") {
            schema["$defs"]["series_decisions"] =
                super::application::schema::series_decisions_schema();
            schema["$defs"]["series_inputs"] = super::application::schema::series_inputs_schema();
            schema["$defs"]["series_dataset"] = super::application::schema::series_dataset_schema();
            schema["$defs"]["series_bindings"] =
                super::application::schema::series_bindings_schema();
            schema["$defs"]["series_layout"] = super::application::schema::series_layout_schema();
        }
        if self.families.contains("copies") {
            schema["$defs"]["copy_spec"] = super::application::schema::copy_spec_schema();
        }
        if self.families.contains("images") {
            schema["$defs"]["image_spec"] = super::application::schema::image_spec_schema();
        }
        if self.families.contains("text_path") {
            schema["$defs"]["text_path_spec"] = super::application::schema::text_path_spec_schema();
        }
        if self.families.contains("text") || self.families.contains("text_path") {
            schema["$defs"]["text_spec"] = super::application::schema::text_spec_schema();
        }
        if self.families.contains("drawing") {
            schema["$defs"]["drawing_source"] = super::application::schema::drawing_source_schema();
        }
        schema["properties"]["actions"] = serde_json::json!({"$ref":"#/$defs/artwork_actions"});
        if let Some(variants) = schema
            .pointer_mut("/properties/operations/items/anyOf")
            .and_then(Value::as_array_mut)
        {
            variants.retain(|v| {
                let kind = v
                    .pointer("/properties/kind/enum/0")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                super::application::capabilities::operation_family(kind)
                    .is_some_and(|family| self.families.contains(family))
            });
            for variant in variants {
                let kind = variant
                    .pointer("/properties/kind/enum/0")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if matches!(
                    kind.as_str(),
                    "update_series"
                        | "import_series_attachment"
                        | "import_series_data"
                        | "edit_series_data"
                        | "refresh_series_sources"
                ) {
                    variant["properties"]["decisions"] =
                        serde_json::json!({"$ref":"#/$defs/series_decisions"});
                }
                if matches!(kind.as_str(), "create_series" | "edit_series_data") {
                    variant["properties"]["inputs"] =
                        serde_json::json!({"$ref":"#/$defs/series_inputs"});
                }
                if matches!(kind.as_str(), "create_series" | "update_series") {
                    for (field, definition) in [
                        ("dataset", "series_dataset"),
                        ("bindings", "series_bindings"),
                        ("layout", "series_layout"),
                    ] {
                        variant["properties"][field] =
                            serde_json::json!({"$ref":format!("#/$defs/{definition}")});
                    }
                }
                if matches!(kind.as_str(), "create_copies" | "update_copies") {
                    variant["properties"]["spec"] = serde_json::json!({"$ref":"#/$defs/copy_spec"});
                }
                if matches!(kind.as_str(), "create_image" | "update_image") {
                    variant["properties"]["spec"] =
                        serde_json::json!({"$ref":"#/$defs/image_spec"});
                }
                if matches!(kind.as_str(), "attach_text_to_path" | "update_text_on_path") {
                    variant["properties"]["path_spec"] =
                        serde_json::json!({"$ref":"#/$defs/text_path_spec"});
                }
                if kind == "update_text_on_path" {
                    variant["properties"]["text"] = serde_json::json!({"$ref":"#/$defs/text_spec"});
                }
                if matches!(
                    variant
                        .pointer("/properties/kind/enum/0")
                        .and_then(Value::as_str),
                    Some("create_text" | "update_text")
                ) {
                    variant["properties"]["spec"] = serde_json::json!({"$ref":"#/$defs/text_spec"});
                }
                if matches!(
                    variant
                        .pointer("/properties/kind/enum/0")
                        .and_then(Value::as_str),
                    Some("create_drawing" | "update_drawing")
                ) {
                    variant["properties"]["source"] =
                        serde_json::json!({"$ref":"#/$defs/drawing_source"});
                }
                if matches!(
                    variant
                        .pointer("/properties/kind/enum/0")
                        .and_then(Value::as_str),
                    Some("create_code" | "update_code")
                ) {
                    variant["properties"]["spec"] = serde_json::json!({"$ref":"#/$defs/code_spec"});
                }
                if variant
                    .pointer("/properties/kind/enum/0")
                    .and_then(Value::as_str)
                    == Some("artwork")
                {
                    variant["properties"]["actions"] =
                        serde_json::json!({"$ref":"#/$defs/artwork_actions"});
                }
            }
        }
        if self.families.contains("file_io") {
            let operations = &mut schema["properties"]["operations"];
            let mut document_batch = operations.clone();
            let variants = document_batch["items"]["anyOf"]
                .as_array_mut()
                .expect("Operation variants");
            let file = variants
                .iter()
                .find(|v| v["properties"]["kind"]["enum"][0] == "file_operation")
                .cloned()
                .expect("File capability variant");
            variants.retain(|v| v["properties"]["kind"]["enum"][0] != "file_operation");
            *operations = serde_json::json!({"anyOf":[document_batch, {
                "type":"array","minItems":1,"maxItems":1,"items":file,
                "description":"Exactly one file operation. After its host receipt continue automatically with the next requested file operation in a new response."
            }]});
        }
        schema
    }
    pub fn names(&self) -> Vec<String> {
        self.families.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn initial_schema_is_smaller_and_expands_only_the_requested_family() {
        let full = super::super::chat_schema::reply_schema().to_string().len();
        let mut scope = SchemaScope::default();
        let initial = scope.schema().to_string().len();
        assert!(initial < full);
        assert!(!scope.schema().to_string().contains("first_page_bind_as"));
        scope.enable("workspace").unwrap();
        let workspace = scope.schema().to_string().len();
        assert!(scope.schema().to_string().contains("first_page_bind_as"));
        assert!(!scope.schema().to_string().contains("content_sha256"));
        assert!(scope.enable("shell").is_err());
        println!("schema_bytes full={full} initial={initial} workspace={workspace}");
    }
    #[test]
    fn connection_probe_does_not_receive_the_application_tool_catalog() {
        let probe = SchemaScope::probe();
        let schema = probe.schema();
        assert_eq!(schema["properties"]["actions"]["maxItems"], 0);
        assert_eq!(schema["properties"]["read"]["type"], "null");
        assert!(!probe.instructions().contains("create_job"));
        assert!(!probe.instructions().contains("create_shape"));
        assert!(probe.instructions().len() < SchemaScope::default().instructions().len());
    }
    #[test]
    fn files_are_singleton_workflows_without_restricting_document_batches() {
        let mut scope = SchemaScope::default();
        scope.enable("file_io").unwrap();
        let schema = scope.schema();
        let branches = schema["properties"]["operations"]["anyOf"]
            .as_array()
            .unwrap();
        assert_eq!(branches.len(), 2);
        assert!(!branches[0].to_string().contains("file_operation"));
        assert_eq!(branches[1]["maxItems"], 1);
        assert_eq!(
            branches[1]["items"]["properties"]["kind"]["enum"][0],
            "file_operation"
        );
        assert!(branches[0]["maxItems"].as_u64().unwrap() > 1);
        assert!(scope.instructions().contains("Continue automatically"));
        scope.enable("drawing").unwrap();
        assert!(scope
            .instructions()
            .contains("editable native drawing sources"));
    }
    #[test]
    fn accounting_distinguishes_estimates_unknown_usage_and_cached_subsets() {
        let estimate = InputEstimate::measure(
            ConnectionKind::CodexCli,
            "Synthetic",
            &SchemaScope::default(),
        );
        assert_eq!(
            estimate.approximate_tokens,
            estimate.total_bytes().div_ceil(4)
        );
        let mut turn = TurnUsage::default();
        turn.start_request(estimate.clone());
        assert_eq!(turn.totals(), (0, 0, 0, 0));
        turn.report(ReportedTokens::parse(ConnectionKind::CodexCli,&json!({"input_tokens":100,"output_tokens":20,"cached_input_tokens":80,"reasoning_output_tokens":10})));
        turn.start_request(estimate);
        assert_eq!(turn.totals(), (100, 20, 80, 1));
        let anthropic = ReportedTokens::parse(ConnectionKind::AnthropicCompatible,&json!({"input_tokens":5,"output_tokens":10,"cache_read_input_tokens":100,"cache_creation_input_tokens":20})).unwrap();
        assert_eq!(anthropic.input, 125);
        assert_eq!(anthropic.cached_input, 100);
    }
    #[test]
    fn monitoring_keeps_every_request_past_eight_and_resume_preserves_previous_reports() {
        let mut usage = TurnUsage::default();
        for _ in 0..12 {
            usage.start_request(InputEstimate::measure(
                ConnectionKind::CodexCli,
                "fixture",
                &SchemaScope::default(),
            ));
            usage.report(ReportedTokens::parse(
                ConnectionKind::CodexCli,
                &json!({"input_tokens":100,"output_tokens":20,"cached_input_tokens":50}),
            ));
        }
        let mut resumed = usage.clone();
        resumed.start_request(InputEstimate::measure(
            ConnectionKind::CodexCli,
            "resume",
            &SchemaScope::default(),
        ));
        assert_eq!(resumed.requests.len(), 13);
        assert_eq!(resumed.totals(), (1200, 240, 600, 12));
        resumed.report(ReportedTokens::parse(
            ConnectionKind::CodexCli,
            &json!({"input_tokens":80,"output_tokens":10}),
        ));
        assert_eq!(resumed.totals(), (1280, 250, 600, 13));
        assert_eq!(usage.requests.len(), 12);
    }

    #[test]
    fn invalid_and_overflowed_provider_counts_are_unknown_never_fabricated_zero() {
        for value in [
            json!({}),
            json!({"input_tokens":-1,"output_tokens":1}),
            json!({"input_tokens":1,"output_tokens":1,"cached_input_tokens":2}),
            json!({"input_tokens":1,"output_tokens":1,"cached_input_tokens":-1}),
            json!({"input_tokens":u64::MAX,"output_tokens":1}),
        ] {
            assert!(ReportedTokens::parse(ConnectionKind::CodexCli, &value).is_none());
        }
        assert!(ReportedTokens::parse(
            ConnectionKind::AnthropicCompatible,
            &json!({"input_tokens":1,"output_tokens":1,"cache_read_input_tokens":-1})
        )
        .is_none());
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReportedTokens {
    pub input: u64,
    pub output: u64,
    pub cached_input: u64,
}
fn optional_count(value: Option<&Value>) -> Option<u64> {
    match value {
        None => Some(0),
        Some(value) => value.as_u64(),
    }
}

impl ReportedTokens {
    pub fn parse(kind: ConnectionKind, value: &Value) -> Option<Self> {
        let anthropic = matches!(
            kind,
            ConnectionKind::AnthropicCompatible | ConnectionKind::ClaudeCli
        );
        let (input, output, cached) = if anthropic {
            let cached = optional_count(value.get("cache_read_input_tokens"))?;
            let written = optional_count(value.get("cache_creation_input_tokens"))?;
            (
                value
                    .get("input_tokens")?
                    .as_u64()?
                    .checked_add(cached)?
                    .checked_add(written)?,
                value.get("output_tokens")?.as_u64()?,
                cached,
            )
        } else {
            let input = value
                .get("input_tokens")
                .or_else(|| value.get("prompt_tokens"))?
                .as_u64()?;
            let output = value
                .get("output_tokens")
                .or_else(|| value.get("completion_tokens"))?
                .as_u64()?;
            let cached = optional_count(
                value
                    .get("cached_input_tokens")
                    .or_else(|| value.pointer("/prompt_tokens_details/cached_tokens")),
            )?;
            (input, output, cached)
        };
        if cached > input || input.checked_add(output).is_none() {
            return None;
        }
        Some(Self {
            input,
            output,
            cached_input: cached,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct InputEstimate {
    #[serde(default)]
    pub history_bytes: usize,
    #[serde(default)]
    pub fresh_read_results: usize,
    pub image_count: usize,
    pub image_bytes: usize,
    pub system_bytes: usize,
    pub context_bytes: usize,
    pub format_schema_bytes: usize,
    pub approximate_tokens: usize,
    pub families: Vec<String>,
}
impl InputEstimate {
    pub fn measure(kind: ConnectionKind, input: &str, scope: &SchemaScope) -> Self {
        let schema = scope.schema();
        let system_bytes = scope.instructions().len();
        let format_schema_bytes = if kind == ConnectionKind::ClaudeCli {
            schema.to_string().len()
        } else {
            0
        };
        let context_bytes = input.len();
        Self {
            history_bytes: 0,
            fresh_read_results: 0,
            image_count: 0,
            image_bytes: 0,
            system_bytes,
            context_bytes,
            format_schema_bytes,
            approximate_tokens: (system_bytes + context_bytes + format_schema_bytes).div_ceil(4),
            families: scope.names(),
        }
    }
    pub fn total_bytes(&self) -> usize {
        self.system_bytes + self.context_bytes + self.format_schema_bytes
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RequestUsage {
    pub estimate: InputEstimate,
    pub reported: Option<ReportedTokens>,
    /// Closed form of the defect when the host refused this request's reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected: Option<super::chat_failure::ReplyDefect>,
}
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TurnUsage {
    pub requests: Vec<RequestUsage>,
}
impl TurnUsage {
    pub fn start_request(&mut self, estimate: InputEstimate) {
        self.requests.push(RequestUsage {
            estimate,
            reported: None,
            rejected: None,
        });
    }
    /// Marks the request in flight as answered by a reply the host refused.
    pub fn reject(&mut self, defect: super::chat_failure::ReplyDefect) {
        if let Some(last) = self.requests.last_mut() {
            last.rejected = Some(defect);
        }
    }
    pub fn rejected(&self) -> usize {
        self.requests
            .iter()
            .filter(|request| request.rejected.is_some())
            .count()
    }
    pub fn report(&mut self, usage: Option<ReportedTokens>) {
        if let Some(last) = self.requests.last_mut() {
            last.reported = usage;
        }
    }
    pub fn totals(&self) -> (u64, u64, u64, usize) {
        self.requests
            .iter()
            .filter_map(|r| r.reported.as_ref())
            .fold((0u64, 0u64, 0u64, 0usize), |(i, o, c, n), r| {
                (
                    i.saturating_add(r.input),
                    o.saturating_add(r.output),
                    c.saturating_add(r.cached_input),
                    n + 1,
                )
            })
    }
}

#[cfg(test)]
mod node_instruction_tests {
    use super::*;
    #[test]
    fn node_read_contract_is_available_before_series_or_geometry_discovery() {
        let mut scope = SchemaScope::default();
        let initial = super::super::chat_schema::system_instructions_for(&scope.schema());
        assert!(initial.contains("query must be the decimal artwork ID"));
        assert!(!initial.contains("Series uses complete native"));
        assert!(!initial.contains("Use edit_nodes with the exact"));
        scope.enable("geometry").unwrap();
        let geometry = super::super::chat_schema::system_instructions_for(&scope.schema());
        assert!(geometry.contains("Use edit_nodes with the exact"));
        assert!(!geometry.contains("Series uses complete native"));
    }
}
