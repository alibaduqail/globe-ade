use super::*;
use globe_core::workspace_files;
use std::{collections::BTreeSet, fs::File, io::Read, path::Path};

const MAX_MODULES: usize = 8;
const MAX_IMPORT_DEPTH: usize = 4;
const MAX_NAMES: usize = 64;

impl Definition {
    // Only an explicit file selection grants access to its folder. The host,
    // approval checks and restarts use the same self-contained source.
    pub fn read_source(path: &Path) -> Result<String> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = workspace_files::open_root(parent)
            .map_err(|e| format!("Cannot open {}. {e}", parent.display()))?;
        let name = path.file_name().ok_or("Choose a workflow file.")?;
        let text = read(&dir, Path::new(name), SOURCE_LIMIT)?;
        let mut parser = Parser {
            text: &text,
            ..Parser::default()
        };
        if !parser.eat("import") {
            return Ok(text);
        }
        let bundle = compile_with(&text, None, |path, remaining| {
            read(&dir, Path::new(path), remaining)
        })?
        .source()?;
        if bundle.len() > SOURCE_LIMIT {
            return Err("The bundled workflow exceeds 64 KiB.".into());
        }
        Ok(bundle)
    }
}

fn read(dir: &File, path: &Path, remaining: usize) -> Result<String> {
    let mut text = String::new();
    workspace_files::open_relative(dir, path)
        .and_then(|file| file.take(remaining as u64 + 1).read_to_string(&mut text))
        .map_err(|e| format!("Cannot read {}. {e}", path.display()))?;
    if text.len() > remaining {
        return Err("The workflow and its modules exceed 64 KiB.".into());
    }
    Ok(text)
}

fn module_path(folder: &str, specifier: &str) -> Result<String> {
    let valid_part = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    };
    specifier
        .strip_prefix("./")
        .filter(|path| {
            folder.len() + path.len() <= 256
                && path.ends_with(".ts")
                && path.split('/').all(valid_part)
        })
        .map(|path| format!("{folder}{path}"))
        .ok_or_else(|| {
            "Import a relative .ts module such as ./helpers/value.ts inside the workflow folder."
                .into()
        })
}

struct Module {
    text: String,
    exports: BTreeMap<String, Arc<Value>>,
    height: usize,
}

struct Modules<F> {
    load: F,
    loaded: BTreeMap<String, Module>,
    visiting: BTreeSet<String>,
    imported: usize,
    exported: usize,
}

impl Parser<'_> {
    pub(super) fn imports(
        &mut self,
        load: impl FnMut(&str, usize) -> Result<String>,
    ) -> Result<BTreeMap<String, String>> {
        let mut modules = Modules {
            load,
            loaded: BTreeMap::new(),
            visiting: BTreeSet::new(),
            imported: 0,
            exported: 0,
        };
        modules.imports(self, "")?;
        Ok(modules
            .loaded
            .into_iter()
            .map(|(path, module)| (path, module.text))
            .collect())
    }

    fn exports(&mut self, declared: &mut usize) -> Result<BTreeMap<String, Arc<Value>>> {
        let mut exports = BTreeMap::new();
        while self.eat("export") {
            self.expect("const")?;
            if *declared == MAX_NAMES {
                return Err("Export at most 64 constants across all workflow modules.".into());
            }
            *declared += 1;
            let name = self.ident()?;
            let declared = if self.eat(":") {
                Some(self.annotation(0)?)
            } else {
                None
            };
            self.expect("=")?;
            let value = self.expr(0)?.into_constant(&mut self.expanded_bytes)?;
            if declared.is_some_and(|shape| !shape.admits(&Schema::of(&value))) {
                return Err(format!("{name} does not match its type."));
            }
            self.expect(";")?;
            self.bind(name.clone(), Binding::Constant(Arc::clone(&value)))?;
            exports.insert(name, value);
        }
        if !self.rest().is_empty() {
            return Err(
                "Workflow modules may contain only named imports and exported constants.".into(),
            );
        }
        Ok(exports)
    }
}

impl<F: FnMut(&str, usize) -> Result<String>> Modules<F> {
    fn imports(&mut self, parser: &mut Parser<'_>, folder: &str) -> Result<usize> {
        let mut height = 0;
        let mut seen = BTreeSet::new();
        while parser.eat("import") {
            parser.expect("{")?;
            let mut names = Vec::new();
            loop {
                if self.imported == MAX_NAMES {
                    return Err("Use at most 64 imported constants.".into());
                }
                self.imported += 1;
                let name = parser.ident()?;
                let local = if parser.eat("as") {
                    parser.ident()?
                } else {
                    name.clone()
                };
                names.push((name, local));
                if !parser.eat(",") {
                    parser.expect("}")?;
                    break;
                }
                if parser.eat("}") {
                    break;
                }
            }
            parser.expect("from")?;
            let specifier = parser.string()?;
            parser.expect(";")?;
            let path = module_path(folder, &specifier)?;
            if !seen.insert(path.clone()) {
                return Err("Import each module once per file.".into());
            }
            let module = self.resolve(&path, parser)?;
            height = height.max(module.height);
            for (name, local) in names {
                let value = module
                    .exports
                    .get(&name)
                    .ok_or_else(|| format!("{specifier} does not export {name}."))?;
                parser.bind(local, Binding::Constant(Arc::clone(value)))?;
            }
        }
        Ok(height)
    }

    fn resolve(&mut self, path: &str, parser: &mut Parser<'_>) -> Result<&Module> {
        let depth = self.visiting.len();
        if depth >= MAX_IMPORT_DEPTH {
            return Err("Workflow imports may be nested at most four levels.".into());
        }
        if !self.loaded.contains_key(path) {
            if !self.visiting.insert(path.to_owned()) {
                return Err(format!("Cyclic workflow import of {path}."));
            }
            if self.loaded.len() + self.visiting.len() > MAX_MODULES {
                return Err("Import up to eight workflow modules in total.".into());
            }
            let remaining = SOURCE_LIMIT - parser.expanded_bytes;
            let text = (self.load)(path, remaining)?;
            if text.len() > remaining {
                return Err("The workflow and its modules exceed 64 KiB.".into());
            }
            let mut helper = Parser {
                text: &text,
                atoms: parser.atoms,
                expanded_bytes: parser.expanded_bytes + text.len(),
                ..Parser::default()
            };
            let folder = path.rfind('/').map_or("", |i| &path[..=i]);
            let height = self
                .imports(&mut helper, folder)
                .map_err(|reason| format!("./{path} {}", helper.error(reason)))?
                + 1;
            let exports = helper
                .exports(&mut self.exported)
                .map_err(|reason| format!("./{path} {}", helper.error(reason)))?;
            parser.atoms = helper.atoms;
            parser.expanded_bytes = helper.expanded_bytes;
            self.visiting.remove(path);
            self.loaded.insert(
                path.to_owned(),
                Module {
                    text,
                    exports,
                    height,
                },
            );
        }
        let module = &self.loaded[path];
        // A previously compiled dependency can also appear on a longer path.
        if depth + module.height > MAX_IMPORT_DEPTH {
            return Err("Workflow imports may be nested at most four levels.".into());
        }
        Ok(module)
    }
}
