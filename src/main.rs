mod config;
mod model;
mod search;
mod ui;

use model::{Document, Format, Kind, Wiki};
use std::env;
use std::io::{self, IsTerminal, Write};
use std::process::{Command, ExitCode};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    match run(env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            print_stderr_line(&format!("lore: {message}"));
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: Vec<String>) -> Result<(), String> {
    if matches!(arguments.first().map(String::as_str), Some("-h" | "--help")) {
        print_help();
        return Ok(());
    }
    if matches!(
        arguments.first().map(String::as_str),
        Some("-v" | "--version")
    ) {
        println!("lore {VERSION}");
        return Ok(());
    }

    let Some(command) = arguments.first().map(String::as_str) else {
        let wiki = open_wiki()?;
        return search_command(&wiki, "", true);
    };
    if command == "init" {
        return init_command(&arguments[1..]);
    }
    let wiki = open_wiki()?;
    match command {
        "add" => add_command(&wiki, &arguments[1..]),
        "search" => search_command(&wiki, &arguments[1..].join(" "), true),
        "context" => search_command(&wiki, &arguments[1..].join(" "), false),
        "show" => show_command(&wiki, required(&arguments, 1, "show requires a slug")?),
        "edit" => edit_command(&wiki, required(&arguments, 1, "edit requires a slug")?),
        "remove" | "rm" => {
            remove_command(&wiki, required(&arguments, 1, "remove requires a slug")?)
        }
        "list" | "ls" => list_command(&wiki),
        "check" => check_command(&wiki),
        _ if command.starts_with('-') => Err(format!("unknown option `{command}`")),
        _ => search_command(&wiki, &arguments.join(" "), true),
    }
}

fn init_command(arguments: &[String]) -> Result<(), String> {
    if matches!(arguments.first().map(String::as_str), Some("-h" | "--help")) {
        println!(
            "Usage: lore init [PATH]\n\nChoose, create, and persist the docs location.\nWithout PATH, lore prompts interactively."
        );
        return Ok(());
    }
    if arguments.len() > 1 {
        return Err("init accepts at most one path".into());
    }
    let requested = if let Some(path) = arguments.first() {
        config::normalize_input(path)?
    } else {
        if !io::stdin().is_terminal() {
            return Err("init requires a path when stdin is not a terminal".into());
        }
        let default = config::resolve_root()?;
        print_stderr(&format!("Docs location [{}]: ", default.display()));
        io::stderr().flush().map_err(error)?;
        let mut response = String::new();
        io::stdin().read_line(&mut response).map_err(error)?;
        let response = response.trim();
        if response.is_empty() {
            default
        } else {
            config::normalize_input(response)?
        }
    };
    let wiki = Wiki::new(requested);
    wiki.initialize()?;
    let root = std::fs::canonicalize(wiki.root())
        .map_err(|err| format!("could not resolve {}: {err}", wiki.root().display()))?;
    let config = config::save_root(&root)?;
    print_stdout_line(&format!("Initialized lore at {}", root.display()));
    print_stdout_line(&format!("Saved configuration to {}", config.path.display()));
    if let Some(warning) = config.durability_warning {
        print_stderr_line(&format!("warning: {warning}"));
    }
    Ok(())
}

fn open_wiki() -> Result<Wiki, String> {
    let wiki = Wiki::new(config::resolve_root()?);
    wiki.open()?;
    Ok(wiki)
}

fn add_command(wiki: &Wiki, arguments: &[String]) -> Result<(), String> {
    let _lock = wiki.lock_exclusive()?;
    let mut kind = None;
    let mut domain = None;
    let mut format = Format::Markdown;
    let mut title = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--kind" | "-k" => {
                index += 1;
                kind = Some(Kind::parse(value(arguments, index, "--kind")?)?);
            }
            "--domain" | "-d" => {
                index += 1;
                domain = Some(value(arguments, index, "--domain")?.to_owned());
            }
            "--format" | "-f" => {
                index += 1;
                format = Format::parse(value(arguments, index, "--format")?)?;
            }
            value if value.starts_with('-') => return Err(format!("unknown add option `{value}`")),
            value => title.push(value),
        }
        index += 1;
    }
    let kind = kind.ok_or("add requires --kind principle|recipe")?;
    let domain = domain.ok_or("add requires --domain DOMAIN")?;
    if title.is_empty() {
        return Err("add requires a title".into());
    }
    let document = wiki.create_template(&title.join(" "), kind, &domain, format)?;
    edit_until_valid(wiki, &document, true)?;
    print_stdout_line(&format!("Created {}", document.path.display()));
    Ok(())
}

fn search_command(wiki: &Wiki, query: &str, interactive: bool) -> Result<(), String> {
    let opens_editor = interactive && io::stdout().is_terminal() && io::stdin().is_terminal();
    let _lock = if opens_editor {
        wiki.lock_exclusive()?
    } else {
        wiki.lock_shared()?
    };
    let documents = validated_documents(wiki)?;
    if opens_editor {
        if let Some(slug) = ui::pick(&documents, query)? {
            let document = documents
                .iter()
                .find(|document| document.metadata.slug == slug)
                .ok_or_else(|| format!("selected document `{slug}` disappeared"))?;
            edit_until_valid(wiki, document, false)?;
        }
        return Ok(());
    }
    let hits = search::search(&documents, query, 5);
    if hits.is_empty() {
        return Err(format!("no documents match `{query}`"));
    }
    for (index, hit) in hits.iter().enumerate() {
        let relative = hit
            .document
            .path
            .strip_prefix(wiki.root())
            .unwrap_or(&hit.document.path);
        let separator = if index > 0 { "\n---\n\n" } else { "" };
        let output = format!(
            "{separator}## {}\nslug: {}\nkind: {}\ndomain: {}\ntags: [{}]\npath: {}\nscore: {:.1}\n\n{}\n",
            hit.document.metadata.title,
            hit.document.metadata.slug,
            hit.document.metadata.kind,
            hit.document.metadata.domain,
            hit.document.metadata.tags.join(", "),
            relative.display(),
            hit.score,
            hit.excerpt
        );
        print_document_output(&output);
    }
    Ok(())
}

fn show_command(wiki: &Wiki, slug: &str) -> Result<(), String> {
    let _lock = wiki.lock_shared()?;
    let document = wiki.find(slug)?;
    print_document_output(&format!("{}\n", document.agent_view(wiki.root())));
    Ok(())
}

fn edit_command(wiki: &Wiki, slug: &str) -> Result<(), String> {
    let _lock = wiki.lock_exclusive()?;
    let document = wiki.find(slug)?;
    edit_until_valid(wiki, &document, false)
}

fn remove_command(wiki: &Wiki, slug: &str) -> Result<(), String> {
    let _lock = wiki.lock_exclusive()?;
    let path = wiki.remove(slug)?;
    print_stdout_line(&format!("Removed {}", path.display()));
    Ok(())
}

fn list_command(wiki: &Wiki) -> Result<(), String> {
    let _lock = wiki.lock_shared()?;
    for document in validated_documents(wiki)? {
        let relative = document
            .path
            .strip_prefix(wiki.root())
            .unwrap_or(&document.path);
        print_stdout_line(&format!(
            "{}\t{}\t{}\t{}",
            document.metadata.slug,
            document.metadata.kind,
            document.metadata.domain,
            relative.display()
        ));
    }
    Ok(())
}

fn check_command(wiki: &Wiki) -> Result<(), String> {
    let _lock = wiki.lock_shared()?;
    let documents = validated_documents(wiki)?;
    println!("Valid: {} document(s)", documents.len());
    Ok(())
}

fn validated_documents(wiki: &Wiki) -> Result<Vec<Document>, String> {
    wiki.validate().map_err(|errors| errors.join("\n"))
}

fn edit_until_valid(wiki: &Wiki, document: &Document, new_document: bool) -> Result<(), String> {
    loop {
        if let Err(editor_error) = open_editor(document) {
            if new_document {
                return Err(preserve_draft(wiki, document, editor_error));
            }
            return Err(editor_error);
        }
        match wiki.validate() {
            Ok(documents) => {
                if documents
                    .iter()
                    .any(|candidate| candidate.path == document.path)
                {
                    if new_document {
                        if let Some(warning) = wiki.commit(document)? {
                            print_stderr_line(&format!("warning: {warning}"));
                        }
                    }
                    return Ok(());
                }
                let message = format!("editor removed or moved {}", document.path.display());
                return Err(if new_document {
                    preserve_draft(wiki, document, message)
                } else {
                    message
                });
            }
            Err(errors) => {
                print_stderr_line("Document validation failed:");
                for message in errors {
                    print_stderr_line(&format!("  - {message}"));
                }
                if !io::stdin().is_terminal() {
                    if new_document {
                        return Err(preserve_draft(wiki, document, "document is invalid".into()));
                    }
                    return Err("document is invalid".into());
                }
                print_stderr(&format!(
                    "Press Enter to edit again, or type q to {}: ",
                    if new_document {
                        "discard the draft"
                    } else {
                        "stop"
                    }
                ));
                if let Err(err) = io::stderr().flush() {
                    let message = format!("could not write validation prompt: {err}");
                    return Err(if new_document {
                        preserve_draft(wiki, document, message)
                    } else {
                        message
                    });
                }
                let mut response = String::new();
                if let Err(err) = io::stdin().read_line(&mut response) {
                    let message = format!("could not read validation response: {err}");
                    return Err(if new_document {
                        preserve_draft(wiki, document, message)
                    } else {
                        message
                    });
                }
                if response.trim().eq_ignore_ascii_case("q") {
                    if new_document {
                        wiki.discard(document)?;
                    }
                    return Err("document is invalid".into());
                }
            }
        }
    }
}

fn preserve_draft(wiki: &Wiki, document: &Document, reason: String) -> String {
    if !wiki.has_artifacts(document) {
        return reason;
    }
    match wiki.quarantine(document) {
        Ok(path) => format!("{reason}; draft preserved in {}", path.display()),
        Err(err) => format!("{reason}; could not quarantine the draft: {err}"),
    }
}

fn open_editor(document: &Document) -> Result<(), String> {
    let editor = env::var("VISUAL")
        .or_else(|_| env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let parts = shell_words::split(&editor)
        .map_err(|err| format!("invalid VISUAL or EDITOR value: {err}"))?;
    let Some((executable, arguments)) = parts.split_first() else {
        return Err("VISUAL or EDITOR is empty".into());
    };
    let mut command = Command::new(executable);
    command.args(arguments).arg(&document.path);
    if let Some(sidecar) = document.sidecar_path() {
        command.arg(sidecar);
    }
    let status = command.status().map_err(error)?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("editor exited with status {status}"))
    }
}

fn required<'a>(arguments: &'a [String], index: usize, message: &str) -> Result<&'a str, String> {
    arguments
        .get(index)
        .map(String::as_str)
        .ok_or_else(|| message.into())
}

fn value<'a>(arguments: &'a [String], index: usize, option: &str) -> Result<&'a str, String> {
    arguments
        .get(index)
        .map(String::as_str)
        .ok_or_else(|| format!("{option} requires a value"))
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn print_document_output(value: &str) {
    print!("{}", terminal_safe(value, io::stdout().is_terminal()));
}

fn print_stdout_line(value: &str) {
    println!("{}", terminal_safe(value, io::stdout().is_terminal()));
}

fn print_stderr(value: &str) {
    eprint!("{}", terminal_safe(value, io::stderr().is_terminal()));
}

fn print_stderr_line(value: &str) {
    eprintln!("{}", terminal_safe(value, io::stderr().is_terminal()));
}

fn terminal_safe(value: &str, terminal: bool) -> std::borrow::Cow<'_, str> {
    if terminal {
        std::borrow::Cow::Owned(escape_terminal_controls(value))
    } else {
        std::borrow::Cow::Borrowed(value)
    }
}

pub(crate) fn escape_terminal_controls(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        if character.is_control() && !matches!(character, '\n' | '\t') {
            output.push_str(&format!("\\u{{{:x}}}", character as u32));
        } else {
            output.push(character);
        }
    }
    output
}

fn print_help() {
    println!(
        "lore {VERSION} - local, LLM-friendly personal knowledge\n\n\
Usage:\n  lore [QUERY]\n  lore init [PATH]\n  lore search [QUERY]\n  lore context [QUERY]\n  lore add --kind KIND --domain DOMAIN [--format FORMAT] TITLE\n  lore show SLUG\n  lore edit SLUG\n  lore remove SLUG\n  lore list\n  lore check\n\n\
Commands:\n  init     Choose and initialize the persistent docs location\n  search   Fuzzy-search documents; interactive on a TTY, excerpts otherwise\n  context  Print ranked excerpts for an agent, even on a TTY\n  add      Create a document from an editor template\n  show     Print one complete document for an agent\n  edit     Open a document and validate it after editing\n  remove   Permanently remove a document and its metadata\n  list     List all managed documents\n  check    Validate metadata, paths, unique slugs, and wiki links\n\n\
Add options:\n  -k, --kind principle|recipe\n  -d, --domain DOMAIN\n  -f, --format md|txt|html  [default: md]\n\n\
Environment:\n  LORE_PATH     Override the configured docs location\n  LORE_CONFIG   Override the config file location\n  VISUAL        Preferred editor command\n  EDITOR        Fallback editor command"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_output_escapes_controls_but_preserves_layout() {
        assert_eq!(
            escape_terminal_controls("line one\nline\ttwo\u{1b}]52;c;payload\u{7}"),
            "line one\nline\ttwo\\u{1b}]52;c;payload\\u{7}"
        );
    }
}
