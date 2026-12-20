mod config;
mod error;
mod model;
mod search;
mod ui;

use error::{Error, Result, ValidationError};
use model::{plain, Document, Format, Wiki};
use std::env;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::{Command, ExitCode};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    match run(env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            print_stderr_line(&format!("lore: {error}"));
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: Vec<String>) -> Result<()> {
    if arguments.first().is_some_and(|arg| arg == "--plain") {
        return plain_command(&arguments[1..]);
    }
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
    if command.starts_with('-') {
        return Err(Error::UnknownOption {
            option: command.to_owned(),
        });
    }

    let wiki = open_wiki()?;

    match command {
        "add" => add_command(&wiki, &arguments[1..]),
        "search" => search_command(&wiki, &arguments[1..].join(" "), true),
        "context" => search_command(&wiki, &arguments[1..].join(" "), false),
        "show" => show_command(&wiki, required(&arguments, 1, "show")?),
        "edit" => edit_command(&wiki, required(&arguments, 1, "edit")?),
        "remove" | "rm" => remove_command(&wiki, required(&arguments, 1, "remove")?),
        "list" | "ls" => list_command(&wiki),
        "drafts" => drafts_command(&wiki, &arguments[1..]),
        "check" => check_command(&wiki),
        _ => search_command(&wiki, &arguments.join(" "), true),
    }
}

fn plain_command(arguments: &[String]) -> Result<()> {
    let [path, command, args @ ..] = arguments else {
        return Err(Error::PlainUsage);
    };
    match command.as_str() {
        "list" | "check" if args.is_empty() => {}
        "show" if args.len() == 1 => {}
        "edit"
            if args.len() == 1
                || (args.is_empty() && io::stdin().is_terminal() && io::stdout().is_terminal()) => {
        }
        "search" | "context" => {}
        _ => return Err(Error::PlainUsage),
    }
    let root = config::normalize_input(path)?;
    let (documents, mut errors) = plain::load(&root)?;
    if command == "check" {
        errors.extend(plain::check_links(&documents));
        if !errors.is_empty() {
            return Err(Error::Invalid(errors));
        }
        println!("Valid: {} document(s)", documents.len());
        return Ok(());
    }
    report_warnings(&errors);
    match command.as_str() {
        "edit" => {
            let selected = match args.first() {
                Some(target) => target.clone(),
                None => {
                    let Some(slug) = ui::pick(&documents, "")? else {
                        return Ok(());
                    };
                    format!("{slug}.md")
                }
            };
            let document = plain::editable(&documents, &selected)?;
            return plain::edit(&root, document, open_editor);
        }
        "show" => print_document_output(plain::show(&documents, &args[0])?),
        "list" => {
            for doc in documents {
                print_stdout_line(&format!("{}.md\t{}", doc.metadata.slug, doc.metadata.title));
            }
        }
        _ => return print_hits(&root, &documents, &args.join(" "), command == "search"),
    }
    Ok(())
}

fn init_command(arguments: &[String]) -> Result<()> {
    if matches!(arguments.first().map(String::as_str), Some("-h" | "--help")) {
        println!(
            "Usage: lore init [PATH]\n\nChoose, create, and persist the docs location.\nWithout PATH, lore prompts interactively."
        );
        return Ok(());
    }

    if arguments.len() > 1 {
        return Err(Error::InitTooManyPaths);
    }
    let requested = if let Some(path) = arguments.first() {
        config::normalize_input(path)?
    } else {
        if !io::stdin().is_terminal() {
            return Err(Error::InitRequiresPath);
        }
        let default = config::resolve_root()?;

        print_stderr(&format!("Docs location [{}]: ", default.display()));
        io::stderr().flush().map_err(Error::Terminal)?;
        let mut response = String::new();
        io::stdin()
            .read_line(&mut response)
            .map_err(Error::Terminal)?;

        let response = response.trim();
        if response.is_empty() {
            default
        } else {
            config::normalize_input(response)?
        }
    };

    let wiki = Wiki::new(requested);
    wiki.initialize()?;

    let root = std::fs::canonicalize(wiki.root()).map_err(Error::io("resolve", wiki.root()))?;
    let config = config::save_root(&root)?;

    print_stdout_line(&format!("Initialized lore at {}", root.display()));
    print_stdout_line(&format!("Saved configuration to {}", config.path.display()));
    if let Some(warning) = config.durability_warning {
        print_stderr_line(&format!("warning: {warning}"));
    }
    Ok(())
}

fn open_wiki() -> Result<Wiki> {
    let wiki = Wiki::new(config::resolve_root()?);
    wiki.open()?;
    Ok(wiki)
}

fn add_command(wiki: &Wiki, arguments: &[String]) -> Result<()> {
    let _lock = wiki.lock_exclusive()?;
    let mut kind = None;
    let mut domain = None;
    let mut format = Format::Markdown;
    let mut title = Vec::new();
    let mut arguments = arguments.iter().map(String::as_str);

    while let Some(argument) = arguments.next() {
        match argument {
            "--kind" | "-k" => kind = Some(next_value(&mut arguments, "--kind")?.parse()?),
            "--domain" | "-d" => domain = Some(next_value(&mut arguments, "--domain")?.to_owned()),
            "--format" | "-f" => format = next_value(&mut arguments, "--format")?.parse()?,
            option if option.starts_with('-') => {
                return Err(Error::UnknownAddOption {
                    option: option.to_owned(),
                })
            }
            word => title.push(word),
        }
    }

    let kind = kind.ok_or(Error::AddRequiresKind)?;
    let domain = domain.ok_or(Error::AddRequiresDomain)?;
    if title.is_empty() {
        return Err(Error::AddRequiresTitle);
    }

    let document = wiki.create_template(&title.join(" "), kind, &domain, format)?;
    edit_until_valid(wiki, &document.path.clone(), Some(&document))?;

    print_stdout_line(&format!("Created {}", document.path.display()));
    Ok(())
}

fn search_command(wiki: &Wiki, query: &str, interactive: bool) -> Result<()> {
    let opens_editor = interactive && io::stdout().is_terminal() && io::stdin().is_terminal();
    if opens_editor {
        // Browsing only needs a shared lock; upgrade once the user commits to editing so
        // an open picker never blocks a concurrent `lore context`.
        let documents = {
            let _lock = wiki.lock_shared()?;
            readable_documents(wiki)?
        };
        let Some(slug) = ui::pick(&documents, query)? else {
            return Ok(());
        };
        let _lock = wiki.lock_exclusive()?;
        let (path, diagnostics) = wiki.find_editable(&slug)?;
        report_warnings(&diagnostics);

        return edit_until_valid(wiki, &path, None);
    }
    let _lock = wiki.lock_shared()?;
    let documents = readable_documents(wiki)?;
    print_hits(wiki.root(), &documents, query, interactive)
}

fn print_hits(
    root: &Path,
    documents: &[Document],
    query: &str,
    fail_on_no_match: bool,
) -> Result<()> {
    let hits = search::search(documents, query, 5);

    if hits.is_empty() {
        if !fail_on_no_match {
            // `context` is agent-facing: no relevant guidance is a normal answer, not a
            // command failure, so it reports on stderr and still exits successfully.
            print_stderr_line(&format!("no documents match `{query}`"));
            return Ok(());
        }
        return Err(Error::NoMatches {
            query: query.to_owned(),
        });
    }

    for (index, hit) in hits.iter().enumerate() {
        let relative = hit
            .document
            .path
            .strip_prefix(root)
            .unwrap_or(&hit.document.path);
        let separator = if index > 0 { "\n---\n\n" } else { "" };

        let meta = &hit.document.metadata;
        let fields = if meta.kind == model::Kind::Plain {
            String::new()
        } else {
            format!(
                "kind: {}\ndomain: {}\ntags: [{}]\n",
                meta.kind,
                meta.domain,
                meta.tags.join(", ")
            )
        };
        let output = format!(
            "{separator}## {}\nslug: {}\n{fields}path: {}\nscore: {:.1}\n\n{}\n",
            meta.title,
            meta.slug,
            relative.display(),
            hit.score,
            hit.excerpt
        );
        print_document_output(&output);
    }
    Ok(())
}

fn show_command(wiki: &Wiki, slug: &str) -> Result<()> {
    let _lock = wiki.lock_shared()?;
    let (document, diagnostics) = wiki.find_parsed(slug)?;
    report_warnings(&diagnostics);
    print_document_output(&format!("{}\n", document.agent_view(wiki.root())));
    Ok(())
}

fn edit_command(wiki: &Wiki, slug: &str) -> Result<()> {
    let _lock = wiki.lock_exclusive()?;
    let (path, diagnostics) = wiki.find_editable(slug)?;
    report_warnings(&diagnostics);

    edit_until_valid(wiki, &path, None)
}

fn remove_command(wiki: &Wiki, slug: &str) -> Result<()> {
    let _lock = wiki.lock_exclusive()?;
    let path = wiki.remove(slug)?;
    print_stdout_line(&format!("Removed {}", path.display()));
    Ok(())
}

fn list_command(wiki: &Wiki) -> Result<()> {
    let _lock = wiki.lock_shared()?;
    for document in readable_documents(wiki)? {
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

/// Lists what an interrupted or abandoned edit left behind, and prunes it on request.
fn drafts_command(wiki: &Wiki, arguments: &[String]) -> Result<()> {
    match arguments.first().map(String::as_str) {
        None => {
            let _lock = wiki.lock_shared()?;
            for draft in wiki.drafts()? {
                let relative = draft.path.strip_prefix(wiki.root()).unwrap_or(&draft.path);
                print_stdout_line(&format!(
                    "{}\t{}",
                    relative.display(),
                    draft.files.join(", ")
                ));
            }

            Ok(())
        }
        Some("prune") => {
            let _lock = wiki.lock_exclusive()?;
            let removed = wiki.discard_drafts()?;
            print_stdout_line(&format!("Removed {removed} draft(s)"));

            Ok(())
        }
        Some(command) => Err(Error::UnknownDraftsCommand {
            command: command.to_owned(),
        }),
    }
}

fn check_command(wiki: &Wiki) -> Result<()> {
    let _lock = wiki.lock_shared()?;
    let documents = validated_documents(wiki)?;
    println!("Valid: {} document(s)", documents.len());
    Ok(())
}

fn validated_documents(wiki: &Wiki) -> Result<Vec<Document>> {
    wiki.validate().map_err(Error::Invalid)
}

fn readable_documents(wiki: &Wiki) -> Result<Vec<Document>> {
    let (documents, warnings) = wiki.readable_documents()?;
    report_warnings(&warnings);
    Ok(documents)
}

fn report_warnings(warnings: &[ValidationError]) {
    for warning in warnings {
        print_stderr_line(&format!("warning: {warning}"));
    }
}

fn edit_until_valid(wiki: &Wiki, path: &Path, draft: Option<&Document>) -> Result<()> {
    loop {
        if let Err(editor_error) = open_editor(path) {
            return Err(match draft {
                Some(document) => preserve_draft(wiki, document, editor_error),
                None => editor_error,
            });
        }

        // Only the document being edited has to end up valid. Problems in other
        // documents are reported but must not trap the user in this loop, or a single
        // unrelated broken file would make `edit` impossible to finish.
        let (mine, theirs): (Vec<_>, Vec<_>) = match wiki.validate() {
            Ok(_) => (Vec::new(), Vec::new()),
            Err(errors) => errors.into_iter().partition(|error| error.concerns(path)),
        };

        if mine.is_empty() {
            if !path.is_file() {
                let moved = Error::EditorMovedDocument {
                    path: path.to_path_buf(),
                };
                return Err(match draft {
                    Some(document) => preserve_draft(wiki, document, moved),
                    None => moved,
                });
            }

            report_warnings(&theirs);
            if let Some(document) = draft {
                if let Some(warning) = wiki.commit(document)? {
                    print_stderr_line(&format!("warning: {warning}"));
                }
            }

            return Ok(());
        }

        print_stderr_line("Document validation failed:");
        for message in &mine {
            print_stderr_line(&format!("  - {message}"));
        }

        if !io::stdin().is_terminal() {
            return Err(match draft {
                Some(document) => preserve_draft(wiki, document, Error::DocumentInvalid),
                None => Error::DocumentInvalid,
            });
        }

        print_stderr(&format!(
            "Press Enter to edit again, or type q to {}: ",
            if draft.is_some() {
                "discard the draft"
            } else {
                "stop"
            }
        ));

        if let Err(err) = io::stderr().flush() {
            let failure = Error::ValidationPromptWrite(err);
            return Err(match draft {
                Some(document) => preserve_draft(wiki, document, failure),
                None => failure,
            });
        }

        let mut response = String::new();
        if let Err(err) = io::stdin().read_line(&mut response) {
            let failure = Error::ValidationPromptRead(err);
            return Err(match draft {
                Some(document) => preserve_draft(wiki, document, failure),
                None => failure,
            });
        }

        if response.trim().eq_ignore_ascii_case("q") {
            if let Some(document) = draft {
                wiki.discard(document)?;
            }
            return Err(Error::DocumentInvalid);
        }
    }
}

fn preserve_draft(wiki: &Wiki, document: &Document, reason: Error) -> Error {
    if !wiki.has_artifacts(document) {
        return reason;
    }

    match wiki.quarantine(document) {
        Ok(path) => Error::DraftPreserved {
            source: Box::new(reason),
            path,
        },
        Err(cause) => Error::DraftQuarantineFailed {
            source: Box::new(reason),
            cause: Box::new(cause),
        },
    }
}

fn open_editor(path: &Path) -> Result<()> {
    let editor = env::var("VISUAL")
        .or_else(|_| env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());

    let parts = shell_words::split(&editor).map_err(Error::InvalidEditor)?;
    let Some((executable, arguments)) = parts.split_first() else {
        return Err(Error::EmptyEditor);
    };

    let mut command = Command::new(executable);
    command.args(arguments).args(model::editor_paths(path));

    let status = command.status().map_err(|source| Error::EditorSpawn {
        editor: executable.clone(),
        source,
    })?;

    if status.success() {
        Ok(())
    } else {
        Err(Error::EditorFailed { status })
    }
}

fn required<'a>(arguments: &'a [String], index: usize, command: &'static str) -> Result<&'a str> {
    arguments
        .get(index)
        .map(String::as_str)
        .ok_or(Error::MissingSlug { command })
}

fn next_value<'a>(arguments: &mut impl Iterator<Item = &'a str>, option: &str) -> Result<&'a str> {
    arguments.next().ok_or_else(|| Error::MissingOptionValue {
        option: option.to_owned(),
    })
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

pub(crate) fn print_stderr_line(value: &str) {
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
    use std::fmt::Write as _;

    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        if character.is_control() && !matches!(character, '\n' | '\t') {
            let _ = write!(output, "\\u{{{:x}}}", character as u32);
        } else {
            output.push(character);
        }
    }
    output
}

fn print_help() {
    println!("Markdown: lore --plain PATH search|context|show|edit|list|check [ARG...]\n  show accepts FILE.md or FILE.md#anchor\n  edit [FILE.md] opens a draft; omit FILE.md for the terminal picker\n");
    println!(
        "lore {VERSION} - local, LLM-friendly personal knowledge\n\n\
Usage:\n  lore [QUERY]\n  lore init [PATH]\n  lore search [QUERY]\n  lore context [QUERY]\n  lore add --kind KIND --domain DOMAIN [--format FORMAT] TITLE\n  lore show SLUG\n  lore edit SLUG\n  lore remove SLUG\n  lore list\n  lore drafts [prune]\n  lore check\n\n\
Commands:\n  init     Choose and initialize the persistent docs location\n  search   Fuzzy-search documents; interactive on a TTY, excerpts otherwise\n  context  Print ranked excerpts for an agent, even on a TTY\n  add      Create a document from an editor template\n  show     Print one complete document for an agent\n  edit     Open a document and validate it after editing\n  remove   Permanently remove a document and its metadata\n  list     List all managed documents\n  drafts   List drafts left by an interrupted edit; `prune` removes them\n  check    Validate metadata, paths, unique slugs, and wiki links\n\n\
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
