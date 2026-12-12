//! Shared file icons for the tree, tabs, changes, search and quick open.
//! Material Icon Theme 5.41.0, https://github.com/material-extensions/vscode-material-icon-theme
//! Unmodified SVGs and their MIT notice are in assets/file-icons.
use rune::Icon;

macro_rules! asset {
    ($name:literal) => {{
        static ICON: Icon = Icon::svg(concat!("ina-file-", $name), include_str!(concat!("../assets/file-icons/", $name, ".svg")));
        &ICON
    }};
}

pub fn file_icon(name: &str, dark: bool) -> &'static Icon {
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, ext)| ext);
    match lower.as_str() {
        "cargo.toml" => asset!("rust"),
        "go.mod" | "go.sum" => asset!("go-mod"),
        "package.json" => asset!("nodejs"),
        "package-lock.json" | ".npmrc" => asset!("npm"),
        "pnpm-lock.yaml" | "pnpm-workspace.yaml" => if dark { asset!("pnpm") } else { asset!("pnpm_light") },
        "yarn.lock" | ".yarnrc.yml" => asset!("yarn"),
        "bun.lock" | "bun.lockb" | "bunfig.toml" => if dark { asset!("bun") } else { asset!("bun_light") },
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitconfig" => asset!("git"),
        "dockerfile" | ".dockerignore" | "docker-compose.yml" | "docker-compose.yaml" | "compose.yml" | "compose.yaml" => asset!("docker"),
        "makefile" | "gnumakefile" => asset!("makefile"),
        "readme" | "readme.md" | "readme.txt" | "readme.rst" => asset!("readme"),
        "license" | "license.md" | "license.txt" | "copying" => asset!("license"),
        ".editorconfig" | ".env" => asset!("settings"),
        n if n.starts_with(".env.") => asset!("settings"),
        n if n.starts_with("tsconfig.") && ext == "json" => asset!("tsconfig"),
        n if n.starts_with("vite.config.") => asset!("vite"),
        n if n.starts_with("eslint.config.") || n.starts_with(".eslintrc") => asset!("eslint"),
        n if n.starts_with("prettier.config.") || n.starts_with(".prettierrc") => asset!("prettier"),
        n if n.ends_with(".d.ts") || n.ends_with(".d.mts") || n.ends_with(".d.cts") => asset!("typescript-def"),
        _ => {
            let stem = lower.rsplit_once('.').map_or("", |(s, _)| s);
            if stem.ends_with(".test") || stem.ends_with(".spec") {
                match ext {
                    "ts" | "tsx" => return asset!("test-ts"),
                    "js" => return asset!("test-js"),
                    "jsx" => return asset!("test-jsx"),
                    _ => {}
                }
            }
            match ext {
                "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tiff" | "avif" | "heic" | "ico" | "icns" => asset!("image"),
                "svg" | "svgz" => asset!("svg"),
                "pdf" => asset!("pdf"),
                "mp4" | "mov" | "avi" | "webm" | "mkv" => asset!("video"),
                "mp3" | "ogg" | "wav" | "m4a" | "flac" => asset!("audio"),
                "otf" | "ttf" | "woff" | "woff2" => asset!("font"),
                "zip" | "tar" | "gz" | "bz2" | "xz" | "7z" | "rar" => asset!("zip"),
                "db" | "sqlite" | "sqlite3" => asset!("database"),
                "lock" => asset!("lock"),
                "csv" | "tsv" => asset!("table"),
                "ini" | "cfg" | "conf" | "env" => asset!("settings"),
                "txt" | "rst" => asset!("document"),
                "wasm" => asset!("webassembly"),
                "jsonc" | "json5" => asset!("json"),
                "fish" => asset!("console"),
                "h" => asset!("c"),
                "gradle" => asset!("gradle"),
                _ => language_icon(name, &lower, dark),
            }
        }
    }
}

fn language_icon(name: &str, lower: &str, dark: bool) -> &'static Icon {
    use rune_kit::syntax::lang_for_path;
    match lang_for_path(name).or_else(|| lang_for_path(lower)).unwrap_or("") {
        "tsx" => asset!("react_ts"),
        "jsx" => asset!("react"),
        "typescript" | "angular-ts" => asset!("typescript"),
        "javascript" => asset!("javascript"),
        "rust" => asset!("rust"),
        "go" => asset!("go"),
        "python" => asset!("python"),
        "c" => asset!("c"),
        "cpp" | "objective-cpp" => asset!("cpp"),
        "csharp" => asset!("csharp"),
        "java" => asset!("java"),
        "kotlin" => asset!("kotlin"),
        "swift" => asset!("swift"),
        "ruby" => asset!("ruby"),
        "php" => asset!("php"),
        "dart" => asset!("dart"),
        "lua" => asset!("lua"),
        "zig" => asset!("zig"),
        "html" | "angular-html" => asset!("html"),
        "css" => asset!("css"),
        "scss" | "sass" => asset!("sass"),
        "vue" => asset!("vue"),
        "svelte" => asset!("svelte"),
        "astro" => asset!("astro"),
        "sql" => asset!("database"),
        "graphql" => asset!("graphql"),
        "markdown" | "mdx" => asset!("markdown"),
        "json" => asset!("json"),
        "yaml" => asset!("yaml"),
        "toml" => if dark { asset!("toml") } else { asset!("toml_light") },
        "xml" => asset!("xml"),
        "zsh" | "bash" | "shell" => asset!("console"),
        "powershell" => asset!("powershell"),
        "dockerfile" => asset!("docker"),
        "makefile" => asset!("makefile"),
        _ => rune_kit::file_icon(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_special_names_before_languages_and_falls_back_to_rune() {
        for (name, id) in [
            ("Cargo.toml", "rust"), ("package.json", "nodejs"), ("app.d.ts", "typescript-def"),
            ("view.test.tsx", "test-ts"), ("view.tsx", "react_ts"), ("main.rs", "rust"),
            ("script.sh", "console"), ("logo.SVG", "svg"), ("src.TS", "typescript"),
            ("Dockerfile", "docker"), ("index.html", "html"), (".env.local", "settings"),
        ] {
            let icon = file_icon(name, true);
            assert_eq!(icon.name, format!("ina-file-{id}"), "{name}");
            assert!(icon.view_box().is_some());
        }
        assert_eq!(file_icon("config.toml", false).name, "ina-file-toml_light");
        assert_eq!(file_icon("unknown.xyz", true).name, rune_kit::file_icon("unknown.xyz").name);
    }
}
