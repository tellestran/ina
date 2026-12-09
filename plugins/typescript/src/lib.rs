//! TypeScript and JavaScript, through TypeScript 7's own server.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ina_plugin::{LanguageServer, Launch, Plugin, Project, Registry, Tool, tools};

const VERSION: &str = "7.0.2";
const URL: &str = "https://registry.npmjs.org/@typescript/typescript-darwin-arm64/-/typescript-darwin-arm64-7.0.2.tgz";
/// npm's `dist.integrity` for it, in hex.
const SHA512: &str = "828c336abf4cc12fda456a7a7f76b8294ab34630198ceb2618d08ce8b713817ba6f9d05f82c05530df8082f38209b82e5f289c93a2c986906ccf131e6c9f2cc8";

pub struct TypeScript;

impl Plugin for TypeScript {
    fn name(&self) -> &'static str {
        "typescript"
    }

    fn title(&self) -> &'static str {
        "TypeScript"
    }

    fn description(&self) -> &'static str {
        "Errors, hover, definitions, references and symbols for TypeScript and JavaScript"
    }

    fn register(&self, r: &mut Registry) {
        r.add::<dyn LanguageServer>(Arc::new(Server));
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            r.add::<dyn Tool>(Arc::new(Own));
        }
    }
}

struct Server;

impl LanguageServer for Server {
    fn name(&self) -> &'static str {
        "typescript"
    }

    fn language(&self, file: &Path) -> Option<&'static str> {
        Some(match file.extension()?.to_str()? {
            "ts" | "mts" | "cts" => "typescript",
            "tsx" => "typescriptreact",
            "js" | "mjs" | "cjs" => "javascript",
            "jsx" => "javascriptreact",
            _ => return None,
        })
    }

    fn watches(&self, file: &Path) -> bool {
        self.language(file).is_some()
            || file.file_name().and_then(|n| n.to_str()).is_some_and(|n| n == "package.json" || n == "jsconfig.json" || (n.starts_with("tsconfig") && n.ends_with(".json")))
    }

    /// The project's own, then Ina's, then one on PATH.
    fn find(&self, p: &Project) -> Result<Launch, String> {
        let mut old = None;
        if p.trusted {
            for dir in p.folders() {
                let modules = dir.join("node_modules");
                // The first copy above the file is the one the project's build uses there.
                if let Some(v) = version(&modules.join("typescript/package.json")) {
                    let bin = modules.join(".bin/tsc");
                    if major(&v) >= 7 && bin.is_file() {
                        return Ok(launch(bin, &v));
                    }
                    old = Some(v);
                    break;
                }
            }
        }
        let note = old.map_or(String::new(), |v| format!(" (project uses {v})"));
        if Own.installed(&p.home) {
            return Ok(launch(binary(&p.home), &format!("{VERSION}{note}")));
        }
        if let Some(bin) = tools::which("tsc")
            && let Some(v) = bin.canonicalize().ok().and_then(|b| b.ancestors().find_map(|a| (a.file_name()? == "typescript").then(|| version(&a.join("package.json")))?))
            && major(&v) >= 7
        {
            return Ok(launch(bin, &format!("{v}{note}")));
        }
        Err(format!("no TypeScript 7{note}: install it in Settings → Plugins"))
    }
}

fn launch(program: PathBuf, version: &str) -> Launch {
    Launch { program, args: vec!["--lsp".into(), "--stdio".into()], label: format!("typescript {version}") }
}

fn version(package: &Path) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(package).ok()?).ok()?;
    v["version"].as_str().map(str::to_owned)
}

fn major(version: &str) -> u32 {
    version.split('.').next().and_then(|m| m.parse().ok()).unwrap_or(0)
}

fn binary(home: &Path) -> PathBuf {
    home.join("package/lib/tsc")
}

/// The native compiler from npm. It needs no Node.
struct Own;

impl Tool for Own {
    fn describe(&self) -> String {
        format!("TypeScript {VERSION} for projects that don't have their own (27.5 MB on disk), from\n  {URL}")
    }

    fn installed(&self, home: &Path) -> bool {
        binary(home).is_file() && version(&home.join("package/package.json")).as_deref() == Some(VERSION)
    }

    fn install(&self, home: &Path) -> Result<(), String> {
        tools::replace(home, |dir| tools::fetch_tar(URL, SHA512, 64 << 20, dir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_copy_wins_and_an_old_one_is_passed_over() {
        let d = std::env::temp_dir().join(format!("ina-ts-{}", std::process::id()));
        tools::remove(&d).unwrap();
        let (root, home) = (d.join("repo"), d.join("home"));
        let put = |at: PathBuf, v: &str| {
            std::fs::create_dir_all(at.join("node_modules/.bin")).unwrap();
            std::fs::create_dir_all(at.join("node_modules/typescript")).unwrap();
            std::fs::write(at.join("node_modules/.bin/tsc"), "").unwrap();
            std::fs::write(at.join("node_modules/typescript/package.json"), format!(r#"{{"version":"{v}"}}"#)).unwrap();
        };
        put(root.clone(), "7.0.2");
        put(root.join("apps/web"), "7.1.0");
        put(root.join("apps/old"), "5.9.3");
        // Above the worktree, so never used.
        put(d.clone(), "7.9.9");
        let at = |f: &str, trusted| Project { root: root.clone(), file: root.join(f), trusted, home: home.clone() };
        assert_eq!(Server.find(&at("apps/web/src/a.ts", true)).unwrap().label, "typescript 7.1.0");
        assert_eq!(Server.find(&at("lib/a.ts", true)).unwrap().program, root.join("node_modules/.bin/tsc"));
        // Ina's own takes over where the project's can't serve.
        std::fs::create_dir_all(home.join("package/lib")).unwrap();
        std::fs::write(home.join("package/lib/tsc"), "").unwrap();
        std::fs::write(home.join("package/package.json"), format!(r#"{{"version":"{VERSION}"}}"#)).unwrap();
        let l = Server.find(&at("apps/old/a.ts", true)).unwrap();
        assert_eq!((l.program, l.label), (binary(&home), format!("typescript {VERSION} (project uses 5.9.3)")));
        assert_eq!(Server.find(&at("lib/a.ts", false)).unwrap().program, binary(&home), "an untrusted project's isn't run");
        tools::remove(&d).unwrap();
    }
}
