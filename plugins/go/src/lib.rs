//! Go, through gopls.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use ina_plugin::{LanguageServer, Launch, Plugin, Project, Registry, Tool, tools};

const VERSION: &str = "v0.24.0";

pub struct Go;

impl Plugin for Go {
    fn name(&self) -> &'static str {
        "go"
    }

    fn title(&self) -> &'static str {
        "Go"
    }

    fn description(&self) -> &'static str {
        "Errors, hover, definitions, references and symbols for Go"
    }

    fn register(&self, r: &mut Registry) {
        r.add::<dyn LanguageServer>(Arc::new(Server));
        r.add::<dyn Tool>(Arc::new(Own));
    }
}

struct Server;

impl LanguageServer for Server {
    fn name(&self) -> &'static str {
        "gopls"
    }

    fn language(&self, file: &Path) -> Option<&'static str> {
        let name = file.file_name()?.to_str()?;
        match name {
            "go.mod" => Some("go.mod"),
            "go.work" => Some("go.work"),
            _ => (file.extension()? == "go").then_some("go"),
        }
    }

    fn watches(&self, file: &Path) -> bool {
        self.language(file).is_some() || file.file_name().is_some_and(|n| n == "go.sum" || n == "go.work.sum")
    }

    /// The user's, then Ina's. Go projects don't carry a gopls of their own.
    fn find(&self, p: &Project) -> Result<Launch, String> {
        if go().is_none() {
            return Err("gopls needs Go: go.dev/dl".into());
        }
        let bin = std::env::var_os("GOBIN").filter(|b| !b.is_empty()).map(PathBuf::from)
            .or_else(|| std::env::var_os("GOPATH").and_then(|g| std::env::split_paths(&g).next()).map(|g| g.join("bin")))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("go/bin")));
        let theirs = tools::which("gopls").or_else(|| bin.map(|b| b.join("gopls")).filter(|b| b.is_file()));
        if let Some(program) = theirs {
            return Ok(Launch { program, args: vec![], label: "gopls".into() });
        }
        if Own.installed(&p.home) {
            return Ok(Launch { program: p.home.join("gopls"), args: vec![], label: format!("gopls {VERSION}") });
        }
        Err("no gopls: ina plugin enable go".into())
    }
}

fn go() -> Option<PathBuf> {
    tools::which("go")
}

/// gopls, built by the user's Go. The checksum database checks its source.
struct Own;

impl Tool for Own {
    fn describe(&self) -> String {
        format!("gopls {VERSION}, if you have none, by running\n  go install golang.org/x/tools/gopls@{VERSION}\n  It downloads the source of gopls and what it depends on, and may download a newer Go to build it")
    }

    fn installed(&self, home: &Path) -> bool {
        home.join("gopls").is_file() && std::fs::read_to_string(home.join("version")).is_ok_and(|v| v == VERSION)
    }

    fn install(&self, home: &Path) -> Result<(), String> {
        let go = go().ok_or("Go isn't installed: go.dev/dl")?;
        tools::replace(home, |dir| {
            tools::run(Command::new(&go).args(["install", &format!("golang.org/x/tools/gopls@{VERSION}")]).env("GOBIN", dir).env("GOFLAGS", ""))?;
            std::fs::write(dir.join("version"), VERSION).map_err(|e| e.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_files_and_no_others() {
        let l = |f: &str| Server.language(Path::new(f));
        assert_eq!((l("a/b.go"), l("go.mod"), l("go.sum"), l("a.ts")), (Some("go"), Some("go.mod"), None, None));
        assert!(Server.watches(Path::new("x/go.sum")));
    }
}
