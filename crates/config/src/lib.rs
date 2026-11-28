#[derive(Debug, PartialEq, Clone)]
pub struct Configuration {
    pub formatter: FormatterConfig,
    pub editor_runs_commands: bool,
    pub plaintext_hover: bool,
    pub auto_compile: bool,
}

impl Configuration {
    pub fn missing(field: &str) {
        eprintln!(
            r#"Missing configuration for {}, Please configure in LSP InitializeParams.initializationOptions, example: {{ "formatter": "internal" }}"#,
            field
        )
    }
}

#[derive(Debug, PartialEq, Clone)]
pub enum FormatterConfig {
    None,
    Internal,
}

impl Default for Configuration {
    fn default() -> Self {
        Self {
            formatter: FormatterConfig::Internal,
            editor_runs_commands: false,
            plaintext_hover: false,
            auto_compile: true,
        }
    }
}
