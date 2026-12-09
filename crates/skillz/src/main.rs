use std::path::PathBuf;
use std::process::ExitCode;

mod provided_skill;
mod tui;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use clap_complete::{generate, Shell};
use skillz_core::{
    default_config_dir, AddOutcome, App, DriftReason, DriftScan, LibraryImportAction,
    LibraryImportConflictResolution, LibraryImportItem, LibraryImportOnConflict, ListRow,
    MigrateOptions, PublishMode, PublishOptions, Scope, SkillzPaths,
};
use tui::RatatuiPrompter;

#[derive(Debug, Parser)]
#[command(
    name = "skillz",
    version,
    about = "Manage agent skill Libraries and Managed Projects",
    after_help = "\
Direction of data flow (everyday verbs):
  add NAME                 Catalog → Project (install when missing)
  add NAME --attach        link on-disk skill → Catalog Lock (no Library write)
  add --source …           stage Upstream into skills_dir (optional --local)
  publish NAME -l LIB      Project → Library (direct main / review Branch Lock)
  update NAME              Library main tip → Project Installation + Lock
  remove NAME              drop Installation + Lock (Catalog unchanged)
"
)]
struct Cli {
    /// Override skillz config directory (default: ~/.config/skillz)
    #[arg(long, global = true, value_name = "DIR", env = "SKILLZ_CONFIG_DIR")]
    config_dir: Option<PathBuf>,

    /// Operate on the user-global skills scope (`~/.agents/skills`)
    #[arg(long, global = true)]
    user: bool,

    /// Machine-readable JSON on stdout (status / drift / list / migrate / publish)
    #[arg(long, global = true)]
    json: bool,

    /// Never prompt (non-interactive); same default as non-TTY stdin
    #[arg(long, global = true)]
    no_prompt: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum DriftSubcommand {
    /// Read-only examine: versions, dates, and content diff for Drift rows
    #[command(after_help = "\
Examples:
  skillz drift diff grilling          full diff for one Owned skill
  skillz drift diff                   diff stat for every drift row
  skillz drift diff a b --patch       full patch for each name
")]
    Diff {
        /// Skill name(s); omit to examine every row in the drift report
        #[arg(value_name = "NAME")]
        names: Vec<String>,
        /// Force full unified diffs (default: stat-only when several or zero names)
        #[arg(long)]
        patch: bool,
    },
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Show Managed Project bindings and installations
    Status,
    /// Scaffold a new Authored skill in the Project skills dir
    #[command(after_help = "\
Notes:
  Without --local the skill stays Unlocked until migrate / Local / add --attach / publish.
  With --local, marks Local authored membership immediately.

Examples:
  skillz new grilling
  skillz new grilling --local
  skillz new grilling -t elixir -t phoenix --local
")]
    New {
        /// Skill name (directory under skills_dir)
        name: String,
        /// Optional tags written into SKILL.md frontmatter
        #[arg(short = 't', long = "tag")]
        tags: Vec<String>,
        /// Mark Local authored membership immediately (otherwise Unlocked)
        #[arg(long)]
        local: bool,
    },
    /// Refresh Installation + Lock from Library Catalog main tip
    #[command(after_help = "\
Notes:
  Pulls Library → Project (remote-aware main tip).
  Use `publish -u` to push Project → Library instead.
  Use `add --attach` to link an on-disk skill without refreshing files from Catalog.

Examples:
  skillz update grilling
  skillz update grilling domain-modeling
")]
    Update {
        /// Skill name(s) to refresh from their Library Lock
        #[arg(value_name = "NAME", required = true)]
        names: Vec<String>,
    },
    /// Drop Installation + Lock (Catalog Entry unchanged)
    #[command(after_help = "\
Examples:
  skillz remove grilling
  skillz remove a b c
")]
    Remove {
        /// Skill name(s) to remove from this scope
        #[arg(value_name = "NAME", required = true)]
        names: Vec<String>,
    },
    /// Publish managed skills to a Library Catalog (Project → Library)
    #[command(after_help = "\
Notes:
  Infers Owned vs Upstream from Project management state — no --as / --source.
  contribution = \"direct\": one main commit. \"review\": one Branch Lock + push/PR by default.
  Unmanaged/Unlocked skills are refused; use --local, migrate, or add --attach first.
  Local + Catalog hit → use add --attach instead.

Examples:
  skillz publish grilling -l personal
  skillz publish a b c -l personal
  skillz publish grilling -l team --dry-run
  skillz publish grilling -l team --no-push
  skillz publish grilling -l team --no-pr
")]
    Publish {
        /// Skill name(s) under the Project skills dir
        #[arg(value_name = "NAME", required = true)]
        names: Vec<String>,
        /// Target Library Binding name
        #[arg(short = 'l', long = "library")]
        library: Option<String>,
        /// All names must already exist in the Catalog (fail on create)
        #[arg(short = 'u', long = "update", conflicts_with = "create_only")]
        update: bool,
        /// All names must be new Catalog Entries (fail if any exist)
        #[arg(long = "create-only", conflicts_with = "update")]
        create_only: bool,
        /// Plan branch/push/PR without writing or network side effects
        #[arg(long)]
        dry_run: bool,
        /// Review Libraries: do not push the Branch Lock branch
        #[arg(long)]
        no_push: bool,
        /// Review Libraries: do not open a PR/MR after push
        #[arg(long)]
        no_pr: bool,
        /// Commit message for the Library commit
        #[arg(short, long)]
        message: Option<String>,
    },
    /// Merge tags onto Library Catalog Entries (Owned SKILL.md or Upstream library.toml)
    Tag {
        /// Skill name(s) in the Library catalog
        #[arg(value_name = "NAME", required = true)]
        names: Vec<String>,
        /// Tag(s) to merge (repeatable; comma-separated OK)
        #[arg(short = 't', long = "tag", required = true)]
        tags: Vec<String>,
        /// Target Library (defaults to the registered Library containing cwd)
        #[arg(short = 'l', long = "library")]
        library: Option<String>,
    },
    /// Report Installation Drift against Locks
    #[command(after_help = "\
Scope (default matches interactive `-i` — current scope only):

  Inside a Managed Project:
    skillz drift              this Project only
    skillz drift -i           interactive board for this Project
    skillz drift -g           all Managed Projects + user-global
    skillz drift --project P  one explicit Managed Project

  User-global:
    skillz drift --user       ~/.agents/skills only
    skillz drift -g           all Managed Projects + user-global

  Outside a Managed Project (without --user/--project/-g): error — pick a scope.

Hooks already pass `--project` for the repo being gated.
")]
    Drift {
        #[command(subcommand)]
        subcommand: Option<DriftSubcommand>,
        /// Exit non-zero when Drift is present (for hooks)
        #[arg(long)]
        check: bool,
        /// Limit to one Managed Project path
        #[arg(long, value_name = "PATH")]
        project: Option<PathBuf>,
        /// Scan every Managed Project in the registry, plus user-global
        #[arg(short = 'g', long = "global", conflicts_with = "project")]
        global: bool,
        /// Allow Drift (also via SKILLZ_ALLOW_DRIFT=1)
        #[arg(long)]
        allow_drift: bool,
        /// Interactive next-actions for the current scope (Ratatui; not with -g)
        #[arg(short = 'i', long, conflicts_with = "global")]
        interactive: bool,
    },
    /// Show or install git/jj Drift hooks for this Managed Project
    Hooks {
        #[command(subcommand)]
        command: HooksCommands,
    },
    /// Plan/apply unmanaged → managed recommendations for this scope
    #[command(after_help = "\
Examples:
  # Review plan (signals + recommended actions); no writes
  skillz migrate --dry-run

  # Safe auto-applies + prompt for indeterminate skills
  skillz migrate --authored

  # Same plan in a TUI chooser (Ratatui)
  skillz migrate -i --authored

  # Fail-closed scripts: abort if anything needs a prompt
  skillz migrate --authored --no-prompt

  # User-global skills scope
  skillz migrate --user --authored --dry-run

  # Attach provenance to one Local/unmanaged skill
  skillz migrate grilling --source github:owner/repo/grilling@abc1234

  # Ignore Skillfile origins when classifying
  skillz migrate --ignore-skillfile --authored
")]
    Migrate {
        /// Optional single skill for `migrate NAME --source`
        #[arg(value_name = "NAME")]
        name: Option<String>,
        /// Set Local + source provenance for NAME
        #[arg(long, value_name = "SOURCE")]
        source: Option<String>,
        /// Print the plan only; write nothing
        #[arg(long)]
        dry_run: bool,
        /// Default no-catalog / no-source outcomes to Local authored
        #[arg(long)]
        authored: bool,
        /// Do not read Skillfile signals
        #[arg(long)]
        ignore_skillfile: bool,
        /// Fail-closed: abort with no writes if any skill needs a prompt
        #[arg(long)]
        no_prompt: bool,
        /// Interactive review of indeterminate skills (Ratatui)
        #[arg(short = 'i', long, conflicts_with = "no_prompt")]
        interactive: bool,
    },
    /// List skills in this Project (default) or the bound Library Catalog
    List {
        /// Restrict to one Library Binding
        #[arg(short = 'l', long = "library")]
        library: Option<String>,
        /// Filter by tag (repeatable; comma-separated allowed; AND)
        #[arg(short = 't', long = "tag")]
        tags: Vec<String>,
        /// Keep only the first Binding match per skill name
        #[arg(long)]
        dedupe: bool,
        /// List full bound Library Catalog instead of Project Installations
        #[arg(long)]
        catalog: bool,
    },
    /// Install, link, or stage skills into this Managed Project
    #[command(after_help = "\
Notes:
  Plain `add NAME` installs from a bound Catalog when the skill dir is missing.
  If the skill dir already exists, it errors — use --attach or --attach --from-library.
  `add NAME --attach` Locks an on-disk skill to a Catalog Entry (does not publish).
  `add NAME --attach --from-library` replaces Installation files from the Catalog, then Locks.
  `add --source SOURCE [NAME]` stages github/path/cmd into skills_dir.
  GitHub remotes may be `github:…`, `https://github.com/…`, or `git@github.com:…`.
  With `--source --local`, marks Local+source (github:/cmd: only). Without --local, Unlocked.

Examples:
  skillz add grilling
  skillz add grilling --attach -l personal
  skillz add grilling --attach --from-library -l personal
  skillz add --source github:owner/repo/skills/foo@abc1234
  skillz add --source https://github.com/campfireshuffle/rex-teams
  skillz add --source git@github.com:campfireshuffle/rex-teams.git
  skillz add --source ./vendor/skills ecto-thinking
  skillz add --source 'cmd:tool skill install --dir {dir}' my-skill --local
")]
    Add {
        /// Skill name(s) to install (omit when using --tag, -i, or --source alone)
        #[arg(value_name = "NAME")]
        names: Vec<String>,
        /// Restrict / disambiguate Library Binding
        #[arg(short = 'l', long = "library")]
        library: Option<String>,
        /// Add all Catalog Entries matching tags (AND)
        #[arg(short = 't', long = "tag")]
        tags: Vec<String>,
        /// Stage from filesystem path, `github:…` / HTTPS / `git@github.com:…`, or `cmd:…`
        #[arg(long, value_name = "SOURCE")]
        source: Option<String>,
        /// With --source: Local+source membership; with catalog add, not applicable
        #[arg(long)]
        local: bool,
        /// Lock an on-disk skill to a Catalog Entry (no Library write)
        #[arg(long)]
        attach: bool,
        /// With --attach: replace Installation files from the Catalog
        #[arg(long)]
        from_library: bool,
        /// Automatically add detected sibling dependencies (no prompt)
        #[arg(long)]
        with_deps: bool,
        /// Do not prompt for or add sibling dependencies
        #[arg(long)]
        no_deps: bool,
        /// Interactive multi-select (Ratatui); works without --tag (filter in UI with /)
        #[arg(short = 'i', long)]
        interactive: bool,
    },
    /// Manage Libraries in the user registry
    Library {
        #[command(subcommand)]
        command: LibraryCommands,
    },
    /// Manage the current Project as a Managed Project
    Project {
        #[command(subcommand)]
        command: ProjectCommands,
    },
    /// Manage the user-global skills scope
    User {
        #[command(subcommand)]
        command: UserCommands,
    },
    /// Install or print the Tool-Provided skillz agent skill
    Skill {
        #[command(subcommand)]
        command: SkillCommands,
    },
    /// Generate shell completions (print script to stdout; redirect to install)
    #[command(after_help = "\
Examples:
  # bash — write into bash-completion's completions dir (or source from ~/.bashrc)
  skillz completions bash > ~/.local/share/bash-completion/completions/skillz

  # zsh — (1) ensure ~/.zfunc is on fpath *before* compinit in ~/.zshrc:
  #         fpath=(~/.zfunc $fpath)
  #         autoload -Uz compinit && compinit
  #       (2) generate the script:
  mkdir -p ~/.zfunc && skillz completions zsh > ~/.zfunc/_skillz
  #       (3) reload the shell (new tab, or: exec zsh)

  # fish
  skillz completions fish > ~/.config/fish/completions/skillz.fish

  # elvish / powershell — print the script, then load it with your shell's usual mechanism
  skillz completions elvish
  skillz completions powershell
")]
    Completions {
        /// Target shell (script goes to stdout — redirect it; see Examples)
        shell: Shell,
    },
}

#[derive(Debug, Subcommand)]
enum LibraryCommands {
    /// Create or adopt a Library skeleton and register it
    #[command(after_help = "\
Notes:
  library.toml records contribution = \"direct\" (default) or \"review\".
  direct: publish writes Library main. review: Branch Lock + PR/MR workflow.
  Legacy files without contribution load as direct.

Examples:
  # New empty Library (skeleton + machine registry entry; contribution=direct)
  skillz library init ~/code/personal-skills --name personal

  # Adopt an existing skills/*/SKILL.md layout (no filesystem moves)
  skillz library init ~/code/team-skills --name team

  # Root-level */SKILL.md dirs must be relocated under skills/ explicitly
  skillz library init ~/code/old-layout --name personal --move

  # Path already has library.toml → use register instead
  skillz library register ~/code/acme-skills --name company --read-only
")]
    Init {
        /// Directory for the new Library
        path: PathBuf,
        /// Registry name for this Library
        #[arg(long)]
        name: String,
        /// Relocate root-level skill directories into `skills/`
        #[arg(long)]
        r#move: bool,
    },
    /// Register an existing Library checkout (requires library.toml)
    #[command(after_help = "\
Examples:
  # Clone/checkout already has library.toml — only update this machine's registry
  skillz library register ~/code/acme-skills --name company

  # Bind a company Library without write expectations
  skillz library register ~/code/acme-skills --name company --read-only

  # Create a new Library (skeleton) instead of registering:
  skillz library init ~/code/personal-skills --name personal
")]
    Register {
        /// Path to an existing Library repo
        path: PathBuf,
        /// Registry name for this Library
        #[arg(long)]
        name: String,
        /// Mark the Library as read-only in this registry
        #[arg(long)]
        read_only: bool,
    },
    /// List Libraries in the machine registry
    #[command(after_help = "\
Examples:
  # Machine registry only (name, rw/ro, VCS, path)
  skillz library list

  # Browse Catalog Entries instead:
  skillz library catalog
  skillz library catalog -l personal -t tools
")]
    List,
    /// Browse Catalog Entries in a registered Library
    #[command(after_help = "\
Examples:
  # Catalog of the registered Library covering cwd
  skillz library catalog

  # Explicit Library + tag filter (AND)
  skillz library catalog -l personal -t tools

  # Registry browse (not Catalog):
  skillz library list
")]
    Catalog {
        /// Library name (defaults to the registered Library containing cwd)
        #[arg(short = 'l', long = "library")]
        library: Option<String>,
        /// Filter by tag (repeatable; comma-separated allowed; AND)
        #[arg(short = 't', long = "tag")]
        tags: Vec<String>,
    },
    /// GitHub Upstream pin currency vs forge tip (read-only; Tool-Provided omitted)
    #[command(after_help = "\
Examples:
  # Catalog currency for the registered Library covering cwd
  skillz library status

  # Explicit Library
  skillz library status -l personal
")]
    Status {
        /// Library name (defaults to the registered Library containing cwd)
        #[arg(short = 'l', long = "library")]
        library: Option<String>,
    },
    /// Bulk-add Upstream Catalog Entries from a GitHub skills repo (Catalog only)
    #[command(after_help = "\
Examples:
  # Preview discovery (fail-closed still reports conflicts as an error)
  skillz library import github:owner/skills -l personal --dry-run

  # Default: abort entire import on any name conflict (no Catalog writes)
  skillz library import github:owner/skills -l personal

  # Import the non-conflicting subset only
  skillz library import github:owner/skills -l personal --on-conflict skip

  # Resolve each conflict (skip / rename / abort), then apply atomically
  skillz library import github:owner/skills -l personal --on-conflict prompt

  # Does not install into a Project or --user scope — Catalog Entries only
")]
    Import {
        /// `github:…`, `https://github.com/…`, or `git@github.com:…`
        source: String,
        /// Target registered Library name (defaults to the Library containing cwd)
        #[arg(short = 'l', long = "library")]
        library: Option<String>,
        /// Limit discovery to this subtree (after any path in `source`)
        #[arg(long)]
        path: Option<String>,
        /// Catalog name for the imported skill (requires exactly one discovery hit)
        #[arg(long)]
        name: Option<String>,
        /// List what would be added/updated/skipped; write nothing
        #[arg(long)]
        dry_run: bool,
        /// Interactive multi-select of discovered skills (Ratatui)
        #[arg(short = 'i', long)]
        interactive: bool,
        /// Assign tags to imported Upstream entries (repeatable; comma-separated OK)
        #[arg(short = 't', long = "tag")]
        tags: Vec<String>,
        /// Conflict policy when a Catalog name is already taken
        #[arg(long = "on-conflict", value_enum, default_value_t = CliImportOnConflict::Fail)]
        on_conflict: CliImportOnConflict,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum CliImportOnConflict {
    /// Abort the entire import when any conflict exists (default)
    Fail,
    /// Import non-conflicting rows; soft-skip conflicts
    Skip,
    /// Resolve each conflict interactively, then apply atomically
    Prompt,
}

impl From<CliImportOnConflict> for LibraryImportOnConflict {
    fn from(value: CliImportOnConflict) -> Self {
        match value {
            CliImportOnConflict::Fail => LibraryImportOnConflict::Fail,
            CliImportOnConflict::Skip => LibraryImportOnConflict::Skip,
            CliImportOnConflict::Prompt => LibraryImportOnConflict::Prompt,
        }
    }
}

#[derive(Debug, Subcommand)]
enum HooksCommands {
    /// Install the Drift gate for this repo's VCS (git pre-commit or jj alias)
    Install,
    /// Show the Drift gate install would write (dry-run; no file changes)
    Show,
}

#[derive(Debug, Subcommand)]
enum ProjectCommands {
    /// Initialize a Managed Project with Library Bindings
    Init {
        /// Library binding (`name` or `name:ro`); repeatable, order = precedence
        #[arg(long = "binding", visible_alias = "bind", required = true)]
        bind: Vec<String>,
        /// Skills directory relative to the Project root
        #[arg(long, default_value = ".agents/skills")]
        skills_dir: String,
    },
    /// Deprecated: use `skillz migrate`
    #[command(hide = true)]
    Import {
        /// Report detection only
        #[arg(long)]
        dry_run: bool,
        /// Import github Skillfile entries into this Library
        #[arg(long = "from", value_name = "SOURCE")]
        from: Option<String>,
        /// Target Library Binding for import/adopt
        #[arg(short = 'l', long = "library")]
        library: Option<String>,
        /// Adopt leftover local skills: `name=upstream|authored|skip` (repeatable)
        #[arg(long = "adopt-local")]
        adopt_local: Vec<String>,
        /// Interactive per-skill adopt (Ratatui)
        #[arg(short = 'i', long)]
        interactive: bool,
    },
}

#[derive(Debug, Subcommand)]
enum UserCommands {
    /// Initialize user-global skills scope with Library Bindings
    Init {
        /// Library binding (`name` or `name:ro`); repeatable
        #[arg(long = "binding", visible_alias = "bind", required = true)]
        bind: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
enum SkillCommands {
    /// Write the embedded skillz SKILL.md into an Installation directory
    Install {
        /// Installation directory (default: `~/.agents/skills/skillz`).
        /// For Tool-Provided `cmd:` sources, pass `{dir}` — SKILL.md is written
        /// directly under that path.
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Print the target path; write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Print the embedded skillz SKILL.md to stdout
    Show,
}

/// Build the clap `Command`, hiding the global `--user` flag when help is for
/// `skillz user` (that subcommand already selects user-global scope).
fn command() -> clap::Command {
    let mut cmd = Cli::command();
    if under_user_subcommand(std::env::args()) {
        cmd = cmd.mut_arg("user", |a| a.hide(true));
    }
    cmd
}

fn under_user_subcommand(args: impl IntoIterator<Item = String>) -> bool {
    let mut args = args.into_iter().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" => break,
            "--config-dir" => {
                let _ = args.next();
            }
            a if a.starts_with("--config-dir=") || a.starts_with('-') => {}
            "user" => return true,
            _ => return false,
        }
    }
    false
}

fn format_add_outcome(outcome: &AddOutcome) -> String {
    match outcome {
        AddOutcome::Installed(l) => format!("added (new) ({})", l.content_hash),
        AddOutcome::Refreshed(l) => format!("updated ({})", l.content_hash),
        AddOutcome::AlreadyPresent(l) => format!("unchanged ({})", l.content_hash),
    }
}

fn print_skill_table(rows: &[ListRow]) {
    let mut name_w = "NAME".len();
    let mut lib_w = "LIBRARY".len();
    let mut tags_w = "TAGS".len();
    let mut avail_w = "AVAIL".len();
    let rendered: Vec<(String, String, String, String)> = rows
        .iter()
        .map(|row| {
            let tags = if row.entry.tags.is_empty() {
                "-".to_string()
            } else {
                row.entry.tags.join(",")
            };
            let avail = row.availability.summary();
            name_w = name_w.max(row.entry.name.len());
            lib_w = lib_w.max(row.entry.library.len());
            tags_w = tags_w.max(tags.len());
            avail_w = avail_w.max(avail.len());
            (
                row.entry.name.clone(),
                row.entry.library.clone(),
                tags,
                avail,
            )
        })
        .collect();
    println!(
        "{:<name_w$}  {:<lib_w$}  {:<tags_w$}  {:<avail_w$}",
        "NAME", "LIBRARY", "TAGS", "AVAIL"
    );
    for (name, library, tags, avail) in rendered {
        println!("{name:<name_w$}  {library:<lib_w$}  {tags:<tags_w$}  {avail:<avail_w$}");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DepsPolicy {
    Always,
    Never,
    Prompt,
}

fn stdin_confirm(prompt: &str) -> bool {
    eprint!("{prompt} [y/N] ");
    let _ = std::io::Write::flush(&mut std::io::stderr());
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim(), "y" | "Y" | "yes" | "YES")
}

fn resolve_missing_deps(
    app: &App,
    skills: &[String],
    library: Option<&str>,
    policy: DepsPolicy,
    mut prompter: Option<&mut dyn skillz_core::Prompter>,
) -> skillz_core::Result<()> {
    let mut missing: Vec<String> = Vec::new();
    for name in skills {
        for dep in app.missing_sibling_deps(name, library)? {
            if !missing.iter().any(|m| m == &dep) && !skills.iter().any(|s| s == &dep) {
                missing.push(dep);
            }
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let add_them = match policy {
        DepsPolicy::Always => true,
        DepsPolicy::Never => {
            eprintln!(
                "note: possible sibling deps not added: {} (--no-deps)",
                missing.join(", ")
            );
            false
        }
        DepsPolicy::Prompt => {
            let detail = format!(
                "Possible sibling dependencies not present: {}",
                missing.join(", ")
            );
            eprintln!("{detail}");
            if let Some(ui) = prompter.as_mut() {
                ui.confirm("Add missing sibling dependencies?", &detail)?
            } else if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                stdin_confirm("Add them now?")
            } else {
                eprintln!("(non-interactive; pass --with-deps to add, or --no-deps to silence)");
                false
            }
        }
    };
    if !add_them {
        return Ok(());
    }
    for dep in &missing {
        match app.add_skill_with_deps(dep, library, true, false, false) {
            Ok((outcome, warn, still_missing)) => {
                if let Some(w) = warn {
                    eprintln!("warning: {w}");
                }
                println!("{dep}: {}", format_add_outcome(&outcome));
                if !still_missing.is_empty() {
                    eprintln!(
                        "warning: still missing for `{dep}`: {}",
                        still_missing.join(", ")
                    );
                }
            }
            Err(e) => eprintln!("warning: could not add dependency `{dep}`: {e}"),
        }
    }
    Ok(())
}

fn reject_nonsensical_user_flag(subcommand: &str, hint: &str) -> skillz_core::Result<()> {
    Err(skillz_core::SkillzError::Message(format!(
        "`skillz {subcommand} … --user` is invalid; {hint}"
    )))
}

fn resolve_migrate_prompt_stdin(
    row: &skillz_core::MigrateSkillPlan,
) -> skillz_core::Result<skillz_core::MigratePromptAnswer> {
    use std::io::{self, Write};
    eprintln!(
        "migrate prompt `{}` [{}]: {}",
        row.name,
        row.matrix,
        row.recommended.label()
    );
    if row.alternatives.is_empty() {
        return Err(skillz_core::SkillzError::Message(format!(
            "no alternatives for indeterminate skill `{}`",
            row.name
        )));
    }
    for (i, alt) in row.alternatives.iter().enumerate() {
        eprintln!("  {}. {}", i + 1, alt.label());
    }
    eprint!("  choose 1-{} / aN=all remaining / q=cancel > ", row.alternatives.len());
    let _ = io::stderr().flush();
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| skillz_core::SkillzError::Message(format!("failed to read stdin: {e}")))?;
    let line = line.trim().to_ascii_lowercase();
    if line == "q" || line == "cancel" {
        return Ok(skillz_core::MigratePromptAnswer::Cancel);
    }
    let (all, num) = if let Some(rest) = line.strip_prefix('a') {
        (true, rest)
    } else {
        (false, line.as_str())
    };
    let idx: usize = num.parse().map_err(|_| {
        skillz_core::SkillzError::Message(format!("invalid migrate choice `{line}`"))
    })?;
    let action = row.alternatives.get(idx.wrapping_sub(1)).ok_or_else(|| {
        skillz_core::SkillzError::Message(format!("migrate choice `{idx}` out of range"))
    })?;
    Ok(if all {
        skillz_core::MigratePromptAnswer::AllRemaining(action.clone())
    } else {
        skillz_core::MigratePromptAnswer::This(action.clone())
    })
}

fn resolve_import_conflict_stdin(
    item: &LibraryImportItem,
) -> skillz_core::Result<LibraryImportConflictResolution> {
    use std::io::{self, Write};
    let reason = match &item.action {
        LibraryImportAction::SkipOwned => "Owned Entry already exists".to_string(),
        LibraryImportAction::SkipCollision { existing_source } => {
            format!("name collision with `{existing_source}`")
        }
        other => format!("{other:?}"),
    };
    eprintln!("conflict: `{}` ({}) — {reason}", item.name, item.source);
    eprint!("  [s]kip / [r]ename / [a]bort > ");
    let _ = io::stderr().flush();
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| skillz_core::SkillzError::Message(format!("failed to read stdin: {e}")))?;
    match line.trim().to_ascii_lowercase().as_str() {
        "s" | "skip" => Ok(LibraryImportConflictResolution::Skip),
        "a" | "abort" | "q" => Ok(LibraryImportConflictResolution::Abort),
        "r" | "rename" => {
            eprint!("  new catalog name > ");
            let _ = io::stderr().flush();
            let mut name = String::new();
            io::stdin().read_line(&mut name).map_err(|e| {
                skillz_core::SkillzError::Message(format!("failed to read stdin: {e}"))
            })?;
            let name = name.trim();
            if name.is_empty() {
                return Err(skillz_core::SkillzError::Message(
                    "rename requires a non-empty catalog name".into(),
                ));
            }
            Ok(LibraryImportConflictResolution::Rename(name.to_string()))
        }
        other => Err(skillz_core::SkillzError::Message(format!(
            "unknown conflict choice `{other}` (use skip, rename, or abort)"
        ))),
    }
}

const HARD_DRIFT_EXIT: u8 = 2;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let msg = err.to_string();
            if msg.starts_with("HARD_DRIFT:") {
                eprintln!("error: {}", msg.trim_start_matches("HARD_DRIFT:").trim());
                ExitCode::from(HARD_DRIFT_EXIT)
            } else {
                eprintln!("error: {err}");
                ExitCode::from(1)
            }
        }
    }
}

fn run() -> skillz_core::Result<()> {
    let cli = Cli::from_arg_matches(&command().get_matches()).unwrap_or_else(|e| e.exit());
    let json = cli.json;
    let no_prompt = cli.no_prompt || !std::io::IsTerminal::is_terminal(&std::io::stdin());

    if let Some(Commands::Completions { shell }) = cli.command {
        let mut cmd = command();
        let name = cmd.get_name().to_string();
        generate(shell, &mut cmd, name, &mut std::io::stdout());
        return Ok(());
    }

    if let Some(Commands::Skill { command }) = cli.command {
        return match command {
            SkillCommands::Show => {
                print!("{}", provided_skill::SKILL_MD);
                Ok(())
            }
            SkillCommands::Install { dir, dry_run } => {
                let dir = dir.unwrap_or_else(provided_skill::default_install_dir);
                if dry_run {
                    let target = provided_skill::skill_md_path(&dir);
                    println!(
                        "dry-run: would install the skillz skill at {}",
                        target.display()
                    );
                    return Ok(());
                }
                let target = provided_skill::install(&dir)?;
                println!("installed the skillz skill at {}", target.display());
                Ok(())
            }
        };
    }

    let config_dir = cli.config_dir.unwrap_or_else(default_config_dir);
    let cwd = std::env::current_dir().map_err(|e| {
        skillz_core::SkillzError::Message(format!("failed to read current directory: {e}"))
    })?;
    let scope = if cli.user {
        Scope::User
    } else {
        Scope::Project
    };
    let app = App::new(SkillzPaths::new(config_dir, cwd)).with_scope(scope);

    match cli.command {
        None => {
            println!(
                "skillz {}\n\nUse `skillz --help` for commands.",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        Some(Commands::Completions { .. }) => unreachable!("handled above"),
        Some(Commands::Skill { .. }) => unreachable!("handled above"),
        Some(Commands::Status) => {
            let report = app.status()?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "cwd": report.cwd,
                        "config": report.config_dir,
                        "managed": report.managed,
                        "skills_dir": report.skills_dir,
                        "bindings": report.bindings.iter().map(|b| serde_json::json!({
                            "name": b.name,
                            "url": b.url,
                            "read_only": b.read_only,
                        })).collect::<Vec<_>>(),
                        "installations": report.installations,
                        "pending_review": report.pending_review,
                        "message": report.message,
                    })
                );
                return Ok(());
            }
            println!("cwd: {}", report.cwd.display());
            println!("config: {}", report.config_dir.display());
            if report.managed {
                if let Some(skills_dir) = &report.skills_dir {
                    println!("skills_dir: {skills_dir}");
                }
                println!("bindings:");
                if report.bindings.is_empty() {
                    println!("  (none)");
                } else {
                    for (i, b) in report.bindings.iter().enumerate() {
                        let ro = if b.read_only { "ro" } else { "rw" };
                        println!("  {}. {} [{ro}] {}", i + 1, b.name, b.url);
                    }
                }
                println!("installations:");
                if report.installations.is_empty() {
                    println!("  (none)");
                } else {
                    for name in &report.installations {
                        println!("  - {name}");
                    }
                }
                println!("pending review:");
                if report.pending_review.is_empty() {
                    println!("  (none)");
                } else {
                    for name in &report.pending_review {
                        println!("  - {name}");
                    }
                }
            }
            println!("{}", report.message);
            Ok(())
        }
        Some(Commands::New { name, tags, local }) => {
            let path = app.skill_new_with_local(&name, &tags, local)?;
            println!("scaffolded skill at {}", path.display());
            if local {
                println!("(Local authored)");
            } else {
                println!("(Unlocked until migrate / Local / `add --attach` / publish)");
            }
            Ok(())
        }
        Some(Commands::Update { names }) => {
            let locks = app.update_skills(&names)?;
            for (name, lock) in names.iter().zip(locks.iter()) {
                println!(
                    "updated `{name}` from library `{}` main @{}",
                    lock.library,
                    lock.rev.as_deref().unwrap_or("?")
                );
            }
            Ok(())
        }
        Some(Commands::Remove { names }) => {
            for (i, name) in names.iter().enumerate() {
                let also: Vec<String> = names[i + 1..].to_vec();
                app.remove_skill_with_context(name, &also)?;
                println!("removed `{name}` (Catalog Entry unchanged)");
            }
            Ok(())
        }
        Some(Commands::Publish {
            names,
            library,
            update,
            create_only,
            dry_run,
            no_push,
            no_pr,
            message,
        }) => {
            let library = library.ok_or_else(|| {
                skillz_core::SkillzError::Message("`publish` requires --library".into())
            })?;
            let mode = if update {
                PublishMode::UpdateOnly
            } else if create_only {
                PublishMode::CreateOnly
            } else {
                PublishMode::Auto
            };
            let report = app.publish_with_options(
                &names,
                &library,
                &PublishOptions {
                    mode,
                    message,
                    dry_run,
                    no_push,
                    no_pr,
                    mock_push: None,
                    mock_pr: None,
                },
            )?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "library": report.library,
                        "contribution": report.contribution.as_str(),
                        "rev": report.rev,
                        "branch": report.branch,
                        "dry_run": report.dry_run,
                        "pushed": report.pushed,
                        "pr_url": report.pr_url,
                        "missing_deps": report.missing_deps,
                        "warnings": report.warnings,
                        "next_steps": report.next_steps,
                        "skills": report.skills.iter().map(|s| serde_json::json!({
                            "name": s.name,
                            "kind": match s.kind {
                                skillz_core::EntryKind::Owned => "owned",
                                skillz_core::EntryKind::Upstream => "upstream",
                                skillz_core::EntryKind::Local => "local",
                            },
                            "created": s.created,
                            "content_hash": s.lock.content_hash,
                        })).collect::<Vec<_>>(),
                    })
                );
                return Ok(());
            }
            if !report.missing_deps.is_empty() {
                eprintln!(
                    "warning: possible sibling dependencies not in this publish batch: {} (consider including them in a follow-up `publish`)",
                    report.missing_deps.join(", ")
                );
            }
            for w in &report.warnings {
                eprintln!("warning: {w}");
            }
            if report.dry_run {
                println!("dry-run: no writes or network side effects");
            }
            for skill in &report.skills {
                let kind = match skill.kind {
                    skillz_core::EntryKind::Owned => "owned",
                    skillz_core::EntryKind::Upstream => "upstream",
                    skillz_core::EntryKind::Local => "local",
                };
                let action = if skill.created { "created" } else { "updated" };
                println!(
                    "publish `{}` → library `{}` {action} as {kind} ({})",
                    skill.name, report.library, skill.lock.content_hash
                );
            }
            if let Some(branch) = &report.branch {
                println!(
                    "library `{}` branch `{branch}` @{}",
                    report.library, report.rev
                );
            } else if !report.dry_run {
                println!("library `{}` main @{}", report.library, report.rev);
            }
            if let Some(url) = &report.pr_url {
                println!("PR/MR: {url}");
            }
            if !report.next_steps.is_empty() {
                println!("Next steps:");
                for step in &report.next_steps {
                    println!("  - {step}");
                }
            }
            Ok(())
        }
        Some(Commands::Tag {
            names,
            tags,
            library,
        }) => {
            let library = app.resolve_library_name(library.as_deref())?;
            let results = app.tag_library_skills(&library, &names, &tags)?;
            for (name, kind, merged) in results {
                let kind = match kind {
                    skillz_core::EntryKind::Owned => "owned",
                    skillz_core::EntryKind::Upstream => "upstream",
                    skillz_core::EntryKind::Local => "local",
                };
                println!(
                    "tagged `{name}` ({kind}) in `{library}`: [{}]",
                    merged.join(", ")
                );
            }
            Ok(())
        }
        Some(Commands::Drift {
            subcommand,
            check,
            project,
            global,
            allow_drift,
            interactive,
        }) => {
            if let Some(DriftSubcommand::Diff { names, patch }) = subcommand {
                if global || project.is_some() {
                    return Err(skillz_core::SkillzError::Message(
                        "`drift diff` uses the current scope only (omit -g/--project)".into(),
                    ));
                }
                let full_patch = patch || names.len() == 1;
                let reports = app.drift_diff_reports(&names, full_patch)?;
                if json {
                    println!("{}", serde_json::to_string(&reports).unwrap_or_else(|_| "[]".into()));
                } else if reports.is_empty() {
                    println!("no drift");
                } else {
                    for report in &reports {
                        let text = report.render_text();
                        print!("{text}");
                        if !text.ends_with('\n') {
                            println!();
                        }
                    }
                }
                return Ok(());
            }
            if allow_drift || App::allow_drift_env() {
                if check {
                    println!("drift check skipped (--allow-drift / SKILLZ_ALLOW_DRIFT)");
                }
                return Ok(());
            }
            if interactive {
                if no_prompt {
                    return Err(skillz_core::SkillzError::Message(
                        "`drift -i` requires an interactive TTY; omit -i or run without --no-prompt"
                            .into(),
                    ));
                }
                // Current App scope only (Project cwd or --user) — same as default report.
                tui::run_drift_board(&app)?;
                return Ok(());
            }
            let scan = if global {
                DriftScan::Global
            } else if let Some(path) = project {
                DriftScan::Project(path)
            } else {
                DriftScan::Current
            };
            let report = app.drift_report(scan)?;
            let hard = report
                .iter()
                .flat_map(|p| &p.items)
                .any(|i| i.reason.fails_check());
            if json {
                let projects: Vec<_> = report
                    .iter()
                    .map(|proj| {
                        serde_json::json!({
                            "project": proj.project,
                            "items": proj.items.iter().map(|item| serde_json::json!({
                                "name": item.name,
                                "reason": item.reason.label(),
                                "fails_check": item.reason.fails_check(),
                            })).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::json!({
                        "projects": projects,
                        "hard_drift": hard,
                        "check": check,
                    })
                );
            } else if report.is_empty() {
                println!("no drift");
            } else {
                let user_skills = app.paths().user_skills_dir();
                for proj in &report {
                    let label = if proj.project == user_skills {
                        format!("user-global: {}", proj.project.display())
                    } else {
                        format!("project: {}", proj.project.display())
                    };
                    println!("{label}");
                    let name_width = proj
                        .items
                        .iter()
                        .map(|item| item.name.len())
                        .max()
                        .unwrap_or(0);
                    for item in &proj.items {
                        let reason = match &item.reason {
                            DriftReason::Unlocked => "unlocked (not in skillz.lock)".to_string(),
                            DriftReason::MissingFiles => "missing installation files".into(),
                            DriftReason::HashMismatch { .. } => {
                                "content hash differs from Lock".into()
                            }
                            DriftReason::PendingReview {
                                library,
                                branch,
                                rev,
                            } => format!(
                                "pending review ({library} `{branch}` @{})",
                                &rev[..rev.len().min(12)]
                            ),
                            DriftReason::SquashFallout { recovery, .. } => {
                                format!("squash fallout — {recovery}")
                            }
                            DriftReason::StaleLock { library } => format!(
                                "stale lock (Library `{library}` main has moved; run `update`)"
                            ),
                            DriftReason::ToolCurrency { locked, probed } => format!(
                                "tool currency (Lock tool `{locked}`, PATH has `{probed}`)"
                            ),
                            DriftReason::ToolCurrencyProbeUnavailable { locked } => format!(
                                "tool currency (Lock tool `{locked}`; PATH version probe unavailable)"
                            ),
                        };
                        println!("  {:<width$}  {reason}", item.name, width = name_width);
                    }
                }
                println!("examine: skillz drift diff NAME");
            }
            if check && hard {
                return Err(skillz_core::SkillzError::Message(
                    "HARD_DRIFT: drift detected; commit blocked (use --allow-drift or SKILLZ_ALLOW_DRIFT=1)"
                        .into(),
                ));
            }
            Ok(())
        }
        Some(Commands::Hooks { command }) => {
            if cli.user {
                return reject_nonsensical_user_flag(
                    "hooks",
                    "hooks attach to a Managed Project's VCS — omit `--user`",
                );
            }
            match command {
            HooksCommands::Install => {
                let paths = app.hooks_install()?;
                for path in paths {
                    println!("installed drift gate at {}", path.display());
                }
                Ok(())
            }
            HooksCommands::Show => {
                let plans = app.hooks_show()?;
                for (i, plan) in plans.iter().enumerate() {
                    if i > 0 {
                        println!();
                    }
                    println!("{}", plan.kind.as_str());
                    println!("  path:    {}", plan.path.display());
                    println!("  status:  {}", plan.status.as_str());
                    println!("  ---");
                    for line in plan.contents.lines() {
                        println!("  {line}");
                    }
                }
                Ok(())
            }
            }
        }
        Some(Commands::Migrate {
            name,
            source,
            dry_run,
            authored,
            ignore_skillfile,
            no_prompt: migrate_no_prompt,
            interactive,
        }) => {
            let no_prompt = no_prompt || migrate_no_prompt;
            if interactive && dry_run {
                return Err(skillz_core::SkillzError::Message(
                    "`migrate` refuses --dry-run with -i; omit one of them".into(),
                ));
            }
            if interactive && no_prompt {
                return Err(skillz_core::SkillzError::Message(
                    "`migrate -i` requires an interactive TTY; omit -i or run without --no-prompt"
                        .into(),
                ));
            }
            if let Some(source) = source {
                let Some(name) = name else {
                    return Err(skillz_core::SkillzError::Message(
                        "`migrate --source` requires exactly one NAME".into(),
                    ));
                };
                let lock = app.migrate_set_source(&name, &source)?;
                println!(
                    "set Local + source for `{name}` ({})",
                    lock.source.as_deref().unwrap_or("-")
                );
                return Ok(());
            }
            if name.is_some() {
                return Err(skillz_core::SkillzError::Message(
                    "`migrate NAME` currently requires `--source` (full single-skill migrate comes later)".into(),
                ));
            }
            let opts = MigrateOptions {
                ignore_skillfile,
                authored,
            };
            if interactive {
                let mut ui = RatatuiPrompter;
                let applied = app.interactive_migrate(&opts, false, &mut ui)?;
                for (name, msg) in applied {
                    println!("{name}: {msg}");
                }
                return Ok(());
            }
            let plan = app.migrate_plan(&opts)?;
            for w in &plan.warnings {
                eprintln!("warning: {w}");
            }
            if plan.rows.is_empty() && plan.warnings.is_empty() {
                println!("(nothing to migrate under {})", plan.skills_dir.display());
                return Ok(());
            }
            for row in &plan.rows {
                let sf = row.skillfile_source.as_deref().unwrap_or("-");
                println!(
                    "{}\t{}\t{}\t{}",
                    row.name,
                    row.matrix,
                    row.recommended.label(),
                    sf
                );
            }
            if dry_run {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "skills_dir": plan.skills_dir,
                            "warnings": plan.warnings,
                            "rows": plan.rows.iter().map(|row| serde_json::json!({
                                "name": row.name,
                                "matrix": row.matrix,
                                "recommended": row.recommended.label(),
                                "skillfile_source": row.skillfile_source,
                            })).collect::<Vec<_>>(),
                        })
                    );
                } else {
                    println!(
                        "dry-run: {} skill(s) planned under {}",
                        plan.rows.len(),
                        plan.skills_dir.display()
                    );
                }
                return Ok(());
            }
            let mut resolver =
                |row: &skillz_core::MigrateSkillPlan| resolve_migrate_prompt_stdin(row);
            let resolve = if no_prompt {
                None
            } else {
                Some(
                    &mut resolver
                        as &mut dyn FnMut(
                            &skillz_core::MigrateSkillPlan,
                        )
                            -> skillz_core::Result<skillz_core::MigratePromptAnswer>,
                )
            };
            let applied = app.migrate_apply(&plan, false, no_prompt, resolve)?;
            for (name, msg) in applied {
                println!("{name}: {msg}");
            }
            Ok(())
        }
        Some(Commands::List {
            library,
            tags,
            dedupe,
            catalog,
        }) => {
            let rows = app.list_skills(library.as_deref(), &tags, dedupe, !catalog)?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "catalog": catalog,
                        "skills": rows.iter().map(|r| serde_json::json!({
                            "name": r.entry.name,
                            "library": r.entry.library,
                            "kind": match r.entry.kind {
                                skillz_core::EntryKind::Owned => "owned",
                                skillz_core::EntryKind::Upstream => "upstream",
                                skillz_core::EntryKind::Local => "local",
                            },
                            "tags": r.entry.tags,
                            "source": r.entry.source,
                        })).collect::<Vec<_>>(),
                    })
                );
                return Ok(());
            }
            if rows.is_empty() {
                if catalog {
                    println!("(no matching Catalog Entries)");
                } else {
                    println!("(no skills in this Project; try `skillz list --catalog`)");
                }
                return Ok(());
            }
            print_skill_table(&rows);
            Ok(())
        }
        Some(Commands::Add {
            names,
            library,
            tags,
            source,
            local,
            attach,
            from_library,
            with_deps,
            no_deps,
            interactive,
        }) => {
            if with_deps && no_deps {
                return Err(skillz_core::SkillzError::Message(
                    "pass only one of --with-deps or --no-deps".into(),
                ));
            }
            if from_library && !attach {
                return Err(skillz_core::SkillzError::Message(
                    "`--from-library` requires `--attach`".into(),
                ));
            }
            if local && source.is_none() {
                return Err(skillz_core::SkillzError::Message(
                    "`add --local` requires `--source` (or use `skillz new NAME --local`)".into(),
                ));
            }
            if source.is_some()
                && (attach || from_library || interactive || !tags.is_empty() || library.is_some())
            {
                return Err(skillz_core::SkillzError::Message(
                    "`add --source` cannot combine with --attach / --from-library / --tag / -i / --library".into(),
                ));
            }
            if interactive && no_prompt {
                return Err(skillz_core::SkillzError::Message(
                    "`add -i` requires an interactive TTY; omit -i or run without --no-prompt"
                        .into(),
                ));
            }
            if attach && (interactive || !tags.is_empty()) {
                return Err(skillz_core::SkillzError::Message(
                    "`add --attach` takes skill name(s); omit -i / --tag".into(),
                ));
            }
            if let Some(source) = source.as_deref() {
                if names.len() > 1 {
                    return Err(skillz_core::SkillzError::Message(
                        "`add --source` takes at most one skill NAME".into(),
                    ));
                }
                let skill_name = names.first().map(String::as_str);
                let (dest, pinned) = app.add_from_source(source, skill_name, local)?;
                println!("staged skill into {}", dest.display());
                if let Some(src) = &pinned {
                    println!("source: {src}");
                }
                if let Some(parent) = dest.parent() {
                    let known = skillz_core::deps::list_skill_names(parent).unwrap_or_default();
                    let present = known.clone();
                    let missing = app
                        .sibling_dep_warnings(&dest, &known, &present)
                        .unwrap_or_default();
                    if !missing.is_empty() {
                        eprintln!(
                            "warning: possible sibling deps not present: {} (best-effort)",
                            missing.join(", ")
                        );
                    }
                    if with_deps && !source.starts_with("github:") && !source.starts_with("cmd:") {
                        let root = std::path::PathBuf::from(source);
                        for dep in missing {
                            if app.add_from_source(root.to_str().unwrap_or(""), Some(&dep), local).is_ok()
                            {
                                println!("staged dependency `{dep}`");
                            }
                        }
                    }
                }
                if local {
                    println!("(Local + source)");
                } else {
                    println!("(Unlocked until migrate / Local / `add --attach` / publish)");
                }
                return Ok(());
            }
            let deps_policy = if with_deps {
                DepsPolicy::Always
            } else if no_deps || no_prompt {
                DepsPolicy::Never
            } else {
                DepsPolicy::Prompt
            };

            if interactive {
                if !names.is_empty() {
                    return Err(skillz_core::SkillzError::Message(
                        "`add -i` does not take skill names; omit names or omit -i".into(),
                    ));
                }
                let mut ui = RatatuiPrompter;
                let added = app.interactive_add_by_tag(&tags, library.as_deref(), &mut ui)?;
                if added.is_empty() {
                    println!("(no skills added)");
                    return Ok(());
                }
                let mut added_names = Vec::new();
                for (skill_name, outcome) in &added {
                    println!("{skill_name}: {}", format_add_outcome(outcome));
                    added_names.push(skill_name.clone());
                }
                resolve_missing_deps(
                    &app,
                    &added_names,
                    library.as_deref(),
                    deps_policy,
                    Some(&mut ui),
                )?;
                return Ok(());
            }
            if !tags.is_empty() {
                if !names.is_empty() {
                    return Err(skillz_core::SkillzError::Message(
                        "`add --tag` does not take skill names; omit names or omit --tag".into(),
                    ));
                }
                let results = app.add_skills_by_tag(&tags, library.as_deref())?;
                if results.is_empty() {
                    println!("(no matching skills to add)");
                    return Ok(());
                }
                let mut added_names = Vec::new();
                for (skill_name, outcome, warn) in results {
                    if let Some(w) = warn {
                        eprintln!("warning: {w}");
                    }
                    println!("{}: {}", skill_name, format_add_outcome(&outcome));
                    added_names.push(skill_name);
                }
                resolve_missing_deps(&app, &added_names, library.as_deref(), deps_policy, None)?;
                return Ok(());
            }
            if names.is_empty() {
                return Err(skillz_core::SkillzError::Message(
                    "provide one or more skill names, --tag, or -i".into(),
                ));
            }
            for name in &names {
                let (outcome, warn, _) = app.add_skill_with_deps(
                    name,
                    library.as_deref(),
                    false,
                    attach,
                    from_library,
                )?;
                if let Some(w) = warn {
                    eprintln!("warning: {w}");
                }
                println!("{name}: {}", format_add_outcome(&outcome));
            }
            resolve_missing_deps(&app, &names, library.as_deref(), deps_policy, None)?;
            Ok(())
        }
        Some(Commands::Library { command }) => {
            if cli.user {
                return Err(skillz_core::SkillzError::Message(
                    "`skillz library …` is machine-global (registry + Library checkouts); omit `--user` (use `skillz user …` for the user-global skills scope)".into(),
                ));
            }
            match command {
            LibraryCommands::Init {
                path,
                name,
                r#move,
            } => {
                let entry = app.library_init(&path, &name, r#move)?;
                println!(
                    "initialized library `{}` at {}",
                    entry.name,
                    entry.path.display()
                );
                Ok(())
            }
            LibraryCommands::Register {
                path,
                name,
                read_only,
            } => {
                let entry = app.library_register(&path, &name, read_only)?;
                let ro = if entry.read_only { " (read-only)" } else { "" };
                println!(
                    "registered library `{}` at {}{ro}",
                    entry.name,
                    entry.path.display()
                );
                Ok(())
            }
            LibraryCommands::List => {
                let entries = app.library_list()?;
                if entries.is_empty() {
                    println!("(no libraries registered)");
                    return Ok(());
                }
                for e in entries {
                    let vcs = e.vcs.map(|v| v.as_str()).unwrap_or("-");
                    let ro = if e.read_only { "ro" } else { "rw" };
                    println!("{}\t{ro}\t{vcs}\t{}", e.name, e.path.display());
                }
                Ok(())
            }
            LibraryCommands::Catalog { library, tags } => {
                let name = app.resolve_library_name(library.as_deref())?;
                let rows = app.list_library_catalog(&name, &tags, false)?;
                if rows.is_empty() {
                    println!("(no matching Catalog Entries in library `{name}`)");
                    return Ok(());
                }
                print_skill_table(&rows);
                Ok(())
            }
            LibraryCommands::Status { library } => {
                let name = app.resolve_library_name(library.as_deref())?;
                let report = app.library_catalog_status(&name)?;
                print!("{}", report.render_text());
                Ok(())
            }
            LibraryCommands::Import {
                source,
                library,
                path,
                name,
                dry_run,
                interactive,
                tags,
                on_conflict,
            } => {
                if interactive && dry_run {
                    return Err(skillz_core::SkillzError::Message(
                        "`library import` refuses --dry-run with -i; omit one of them".into(),
                    ));
                }
                let on_conflict = LibraryImportOnConflict::from(on_conflict);
                if on_conflict == LibraryImportOnConflict::Prompt && dry_run {
                    return Err(skillz_core::SkillzError::Message(
                        "`library import` refuses --dry-run with --on-conflict prompt; omit one of them".into(),
                    ));
                }
                let library = app.resolve_library_name(library.as_deref())?;
                let mut prompt_resolver =
                    |item: &LibraryImportItem| resolve_import_conflict_stdin(item);
                let report = if interactive {
                    let mut ui = RatatuiPrompter;
                    let resolver: Option<
                        &mut dyn FnMut(&LibraryImportItem) -> skillz_core::Result<LibraryImportConflictResolution>,
                    > = if on_conflict == LibraryImportOnConflict::Prompt {
                        Some(&mut prompt_resolver)
                    } else {
                        None
                    };
                    app.interactive_library_import(
                        &source,
                        &library,
                        path.as_deref(),
                        &tags,
                        name.as_deref(),
                        on_conflict,
                        resolver,
                        &mut ui,
                    )?
                } else if on_conflict == LibraryImportOnConflict::Prompt {
                    app.library_import_filtered(
                        &source,
                        &library,
                        path.as_deref(),
                        dry_run,
                        None,
                        &tags,
                        name.as_deref(),
                        on_conflict,
                        Some(&mut prompt_resolver),
                    )?
                } else {
                    app.library_import(
                        &source,
                        &library,
                        path.as_deref(),
                        dry_run,
                        &tags,
                        name.as_deref(),
                        on_conflict,
                    )?
                };
                let prefix = if report.dry_run { "dry-run " } else { "" };
                if report.items.is_empty() {
                    println!("{prefix}no skills discovered");
                    return Ok(());
                }
                for item in &report.items {
                    match &item.action {
                        LibraryImportAction::Add => {
                            println!("{prefix}add\t{}\t{}", item.name, item.source);
                        }
                        LibraryImportAction::Update => {
                            println!("{prefix}update\t{}\t{}", item.name, item.source);
                        }
                        LibraryImportAction::SkipIdentical => {
                            println!("{prefix}skip\t{}\t{} (identical)", item.name, item.source);
                        }
                        LibraryImportAction::SkipCollision { existing_source } => {
                            eprintln!(
                                "warning: skip `{}` — name collision with existing source `{existing_source}`",
                                item.name
                            );
                            println!(
                                "{prefix}skip\t{}\t{} (collision)",
                                item.name, item.source
                            );
                        }
                        LibraryImportAction::SkipOwned => {
                            eprintln!(
                                "warning: skip `{}` — Owned Entry already exists in library",
                                item.name
                            );
                            println!("{prefix}skip\t{}\t{} (owned)", item.name, item.source);
                        }
                    }
                }
                let added = report
                    .items
                    .iter()
                    .filter(|i| {
                        matches!(
                            i.action,
                            LibraryImportAction::Add | LibraryImportAction::Update
                        )
                    })
                    .count();
                println!(
                    "{prefix}{} skill(s) planned; {} add/update for library `{}`",
                    report.items.len(),
                    added,
                    report.library
                );
                Ok(())
            }
            }
        }
        Some(Commands::Project { command }) => {
            if cli.user {
                return reject_nonsensical_user_flag(
                    "project",
                    "use `skillz user init` for the user-global skills scope, or omit `--user`",
                );
            }
            match command {
            ProjectCommands::Init { bind, skills_dir } => {
                let skills = if skills_dir == ".agents/skills" {
                    None
                } else {
                    Some(skills_dir.as_str())
                };
                let config = app.project_init(&bind, skills)?;
                println!(
                    "initialized Managed Project with {} binding(s); skills_dir={}",
                    config.bindings.len(),
                    config.skills_dir
                );
                for b in &config.bindings {
                    let ro = if b.read_only { "ro" } else { "rw" };
                    println!("  - {} [{ro}] {}", b.name, b.url);
                }
                Ok(())
            }
            ProjectCommands::Import {
                dry_run,
                from,
                library,
                adopt_local,
                interactive,
            } => {
                eprintln!(
                    "warning: `skillz project import` is deprecated; prefer `skillz migrate` (and `migrate --user`)"
                );
                if interactive {
                    let library = library.as_deref().ok_or_else(|| {
                        skillz_core::SkillzError::Message(
                            "`project import -i` requires --library".into(),
                        )
                    })?;
                    let mut ui = RatatuiPrompter;
                    let results = app.interactive_import_adopt(library, &mut ui)?;
                    for (name, msg) in results {
                        println!("{name}: {msg}");
                    }
                    return Ok(());
                }
                if dry_run {
                    let plan = app.project_import_dry_run()?;
                    println!("skills_dir: {}", plan.skills_dir.display());
                    println!(
                        "skillfile: {}",
                        plan.skillfile
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "(none)".into())
                    );
                    println!("skillfile entries:");
                    for e in &plan.skillfile_entries {
                        println!("  - {} ({})", e.name, e.source);
                    }
                    println!("local skills: {}", plan.local_skills.join(", "));
                    println!("leftovers:");
                    for name in &plan.leftovers {
                        println!("  - {name}");
                    }
                    return Ok(());
                }
                let mut did_work = false;
                if let Some(ref from_src) = from {
                    if from_src != "skillfile" {
                        return Err(skillz_core::SkillzError::Message(format!(
                            "unknown --from `{from_src}` (supported: skillfile)"
                        )));
                    }
                    let library = library.as_deref().ok_or_else(|| {
                        skillz_core::SkillzError::Message(
                            "`project import --from skillfile` requires --library".into(),
                        )
                    })?;
                    let imported = app.project_import_from_skillfile(library)?;
                    println!("imported {} Skillfile entr(y/ies)", imported.len());
                    for name in imported {
                        println!("  - {name}");
                    }
                    did_work = true;
                }
                if !adopt_local.is_empty() {
                    let library = library.as_deref().ok_or_else(|| {
                        skillz_core::SkillzError::Message(
                            "`--adopt-local` requires --library".into(),
                        )
                    })?;
                    let results = app.project_adopt_local(library, &adopt_local)?;
                    for (name, msg) in results {
                        println!("{name}: {msg}");
                    }
                    did_work = true;
                }
                if !did_work {
                    return Err(skillz_core::SkillzError::Message(
                        "specify --dry-run, --from skillfile, and/or --adopt-local".into(),
                    ));
                }
                Ok(())
            }
            }
        }
        Some(Commands::User { command }) => match command {
            UserCommands::Init { bind } => {
                let config = app.user_init(&bind)?;
                println!(
                    "initialized user scope with {} binding(s); skills_dir={}",
                    config.bindings.len(),
                    config.skills_dir
                );
                Ok(())
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_parses_multiple_skill_names() {
        let cli = Cli::try_parse_from(["skillz", "add", "foo", "bar", "baz"]).unwrap();
        match cli.command {
            Some(Commands::Add { names, .. }) => {
                assert_eq!(names, vec!["foo", "bar", "baz"]);
            }
            other => panic!("expected Add, got {other:?}"),
        }
    }

    #[test]
    fn commands_accept_short_library_alias() {
        let add = Cli::try_parse_from(["skillz", "add", "foo", "-l", "personal"]).unwrap();
        match add.command {
            Some(Commands::Add { library, .. }) => {
                assert_eq!(library.as_deref(), Some("personal"));
            }
            other => panic!("expected Add, got {other:?}"),
        }

        let publish =
            Cli::try_parse_from(["skillz", "publish", "foo", "-l", "personal"]).unwrap();
        match publish.command {
            Some(Commands::Publish { library, .. }) => {
                assert_eq!(library.as_deref(), Some("personal"));
            }
            other => panic!("expected Publish, got {other:?}"),
        }

        let tag = Cli::try_parse_from(["skillz", "tag", "foo", "-t", "tools", "-l", "personal"])
            .unwrap();
        match tag.command {
            Some(Commands::Tag { library, .. }) => {
                assert_eq!(library.as_deref(), Some("personal"));
            }
            other => panic!("expected Tag, got {other:?}"),
        }

        let list = Cli::try_parse_from(["skillz", "list", "-l", "personal"]).unwrap();
        match list.command {
            Some(Commands::List { library, .. }) => {
                assert_eq!(library.as_deref(), Some("personal"));
            }
            other => panic!("expected List, got {other:?}"),
        }

        let import = Cli::try_parse_from([
            "skillz",
            "project",
            "import",
            "-l",
            "personal",
            "--dry-run",
        ])
        .unwrap();
        match import.command {
            Some(Commands::Project {
                command: ProjectCommands::Import { library, .. },
            }) => {
                assert_eq!(library.as_deref(), Some("personal"));
            }
            other => panic!("expected project import, got {other:?}"),
        }
    }

    #[test]
    fn publish_parses_multiple_skill_names_and_modes() {
        let cli = Cli::try_parse_from([
            "skillz",
            "publish",
            "foo",
            "bar",
            "--library",
            "personal",
            "-u",
            "-m",
            "batch",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Publish {
                names,
                library,
                update,
                create_only,
                dry_run,
                no_push,
                no_pr,
                message,
            }) => {
                assert_eq!(names, vec!["foo", "bar"]);
                assert_eq!(library.as_deref(), Some("personal"));
                assert!(update);
                assert!(!create_only);
                assert!(!dry_run);
                assert!(!no_push);
                assert!(!no_pr);
                assert_eq!(message.as_deref(), Some("batch"));
            }
            other => panic!("expected Publish, got {other:?}"),
        }
        let err = Cli::try_parse_from(["skillz", "libcommit", "foo", "-l", "personal"]);
        assert!(err.is_err(), "libcommit must not be a CLI command");
    }

    #[test]
    fn tag_parses_multiple_skills_and_tags() {
        let cli = Cli::try_parse_from([
            "skillz",
            "tag",
            "foo",
            "bar",
            "-t",
            "elixir",
            "--tag",
            "phoenix",
            "--library",
            "personal",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Tag {
                names,
                tags,
                library,
            }) => {
                assert_eq!(names, vec!["foo", "bar"]);
                assert_eq!(tags, vec!["elixir", "phoenix"]);
                assert_eq!(library.as_deref(), Some("personal"));
            }
            other => panic!("expected Tag, got {other:?}"),
        }
    }

    #[test]
    fn list_accepts_short_tag_alias() {
        let cli = Cli::try_parse_from(["skillz", "list", "-t", "elixir"]).unwrap();
        match cli.command {
            Some(Commands::List { tags, .. }) => assert_eq!(tags, vec!["elixir"]),
            other => panic!("expected List, got {other:?}"),
        }
    }

    #[test]
    fn library_list_is_registry_only() {
        let cli = Cli::try_parse_from(["skillz", "library", "list"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Library {
                command: LibraryCommands::List
            })
        ));
        assert!(Cli::try_parse_from(["skillz", "library", "list", "--catalog"]).is_err());
    }

    #[test]
    fn library_status_parses_short_library() {
        let cli = Cli::try_parse_from(["skillz", "library", "status", "-l", "personal"]).unwrap();
        match cli.command {
            Some(Commands::Library {
                command: LibraryCommands::Status { library },
            }) => {
                assert_eq!(library.as_deref(), Some("personal"));
            }
            other => panic!("expected library status, got {other:?}"),
        }
    }

    #[test]
    fn library_catalog_parses_short_library_and_tag() {
        let cli = Cli::try_parse_from([
            "skillz",
            "library",
            "catalog",
            "-l",
            "personal",
            "-t",
            "tools",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Library {
                command: LibraryCommands::Catalog { library, tags },
            }) => {
                assert_eq!(library.as_deref(), Some("personal"));
                assert_eq!(tags, vec!["tools"]);
            }
            other => panic!("expected library catalog, got {other:?}"),
        }
    }

    #[test]
    fn project_and_hooks_parse_with_user_flag_for_rejection() {
        // clap still accepts the global flag; run() rejects it.
        let project = Cli::try_parse_from([
            "skillz",
            "--user",
            "project",
            "init",
            "--binding",
            "personal",
        ])
        .unwrap();
        assert!(project.user);
        assert!(matches!(
            project.command,
            Some(Commands::Project {
                command: ProjectCommands::Init { .. }
            })
        ));

        let hooks = Cli::try_parse_from(["skillz", "hooks", "show", "--user"]).unwrap();
        assert!(hooks.user);
        assert!(matches!(
            hooks.command,
            Some(Commands::Hooks {
                command: HooksCommands::Show
            })
        ));

        let user_init =
            Cli::try_parse_from(["skillz", "user", "init", "--binding", "personal"]).unwrap();
        assert!(!user_init.user);
        assert!(matches!(
            user_init.command,
            Some(Commands::User {
                command: UserCommands::Init { .. }
            })
        ));
    }

    #[test]
    fn reject_nonsensical_user_flag_message() {
        let err = reject_nonsensical_user_flag(
            "project",
            "use `skillz user init` for the user-global skills scope, or omit `--user`",
        )
        .unwrap_err();
        assert!(err.to_string().contains("project"));
        assert!(err.to_string().contains("user init"));
        let err = reject_nonsensical_user_flag(
            "hooks",
            "hooks attach to a Managed Project's VCS — omit `--user`",
        )
        .unwrap_err();
        assert!(err.to_string().contains("hooks"));
    }
}
