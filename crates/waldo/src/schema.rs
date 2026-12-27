//! Prints Waldo's tool schemas and model contract for agent harnesses,
//! prompt files, and registries.

use serde_json::json;
use std::process::ExitCode;
use waldo_runtime::tools::{self, ContractMode};

/// Formats the schema output from CLI flags (`--compact`, `--json`, `--screen-only`, `--hybrid`).
pub fn render(args: &[String]) -> Result<String, String> {
    let mut compact = false;
    let mut mode = ContractMode::Hybrid;
    for arg in args {
        match arg.as_str() {
            "--compact" | "-c" => compact = true,
            "--json" | "-j" => compact = false,
            "--screen-only" => mode = ContractMode::ScreenOnly,
            "--hybrid" => mode = ContractMode::Hybrid,
            other => {
                return Err(format!(
                    "unknown flag \"{other}\". Usage: waldo schema [--compact|--json] [--hybrid|--screen-only]"
                ));
            }
        }
    }
    if compact {
        Ok(tools::compact_schema(mode))
    } else {
        let payload = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "mode": match mode {
                ContractMode::Hybrid => "hybrid",
                ContractMode::ScreenOnly => "screen-only",
            },
            "instructions": match mode {
                ContractMode::Hybrid => tools::contract(mode).to_string(),
                ContractMode::ScreenOnly => tools::instructions(),
            },
            "tools": tools::list(),
        });
        serde_json::to_string_pretty(&payload).map_err(|e| format!("{e}"))
    }
}

pub fn main(args: &[String]) -> ExitCode {
    match render(args) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("waldo schema: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_and_compact_modes_work() {
        let j = render(&[]).unwrap();
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["mode"], "hybrid");
        assert_eq!(v["tools"].as_array().unwrap().len(), 10);

        let c = render(&["--compact".into(), "--screen-only".into()]).unwrap();
        assert!(c.contains("run(") && c.contains("wait("));
        assert!(c.contains("Strictly use only these Waldo tools"));

        assert!(render(&["--bogus".into()]).is_err());
    }
}
