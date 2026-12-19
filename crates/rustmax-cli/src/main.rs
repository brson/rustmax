mod analytics;
mod books;
mod cargo_install;
mod highlight;
mod impls;
mod library_gen;
mod library_linkcheck;
mod linkcheck;
mod moldman;
mod purge;
mod rmxbook;
mod rmxdoc;
mod rustc_lints;
mod search;
mod tools;
mod topics;
mod www;

use include_dir::{include_dir, Dir};
use rmx::prelude::*;
use rmx::{clap, serde, serde_json};
use std::path::Path;

use tools::Tool;

static TEMPLATE_DIR: Dir = include_dir!("$CARGO_MANIFEST_DIR/assets/template");

/// The guide printed by `rustmax agents` and published as `/agent-guide.md`.
const AGENT_GUIDE: &str = include_str!("../assets/agent-guide.md");

fn main() -> AnyResult<()> {
    let opts = <CliOpts as clap::Parser>::parse();
    opts.run()
}

#[derive(clap::Parser)]
#[command(version)]
struct CliOpts {
    #[command(subcommand)]
    cmd: CliCmd,
}

#[derive(clap::Subcommand)]
enum CliCmd {
    /// Print a guide to rustmax for coding agents.
    Agents(CliCmdAgents),

    /// List all available tools.
    ListTools(CliCmdListTools),

    /// Install all tools.
    InstallTools(CliCmdInstallTools),
    /// Update all tools.
    UpdateTools(CliCmdUpdateTools),
    /// Uninstall all tools.
    UninstallTools(CliCmdUninstallTools),
    /// Show status of all tools.
    ToolsStatus(CliCmdToolsStatus),

    /// Install a specific tool.
    InstallTool(CliCmdInstallTool),
    /// Update a specific tool.
    UpdateTool(CliCmdUpdateTool),
    /// Uninstall a specific tool.
    UninstallTool(CliCmdUninstallTool),
    /// Show status of a specific tool.
    ToolStatus(CliCmdToolStatus),

    /// List books in the library.
    ListLibrary(CliCmdListLibrary),
    /// Build the library or a specific book.
    BuildLibrary(CliCmdBuildLibrary),
    /// Refresh the library or a specific book.
    RefreshLibrary(CliCmdRefreshLibrary),
    /// Generate the library.html page.
    GenerateLibraryPage(CliCmdGenerateLibraryPage),
    /// Report broken links within the rendered library.
    CheckLibraryLinks(CliCmdCheckLibraryLinks),

    /// Build a book using the rmxbook renderer.
    Rmxbook(CliCmdRmxbook),

    /// Run doctests from crate examples.
    Doctest(CliCmdDoctest),

    /// Create a new project from template.
    NewProject(CliCmdNewProject),

    /// Write rustfmt.toml configuration file.
    WriteFmtConfig(CliCmdWriteFmtConfig),
    /// Write deny.toml configuration file.
    WriteCargoDenyConfig(CliCmdWriteCargoDenyConfig),
    /// Write clippy-control.toml configuration file.
    WriteClippyControlConfig(CliCmdWriteClippyControlConfig),

    /// Run all code quality checks.
    RunAllChecks(CliCmdRunAllChecks),

    /// Delete build artifacts that cargo has not used recently.
    Purge(CliCmdPurge),

    /// Generate HTML API docs for the current workspace with rustmax's rustdoc renderer.
    Rmxdoc(CliCmdRmxdoc),

    /// Build a static cross-referenced source browser for a cargo workspace.
    Browse(CliCmdBrowse),

    /// Generate API docs, a source browser, and architecture pages for the current workspace, linked to each other.
    RmxdocBrowse(CliCmdRmxdocBrowse),

    /// Rank a workspace's abstractions and report how they relate. Needs the pinned nightly.
    Arch(CliCmdArch),

    /// Validate the topic index.
    ValidateTopics(CliCmdValidateTopics),

    /// Validate that link substitutions resolve in the built site.
    ValidateLinks(CliCmdValidateLinks),

    /// Add the production analytics tracker to every page of the built site.
    AddAnalytics(CliCmdAddAnalytics),

    /// Summarize the topic index.
    SummarizeTopics(CliCmdSummarizeTopics),

    /// Export topic search index as JSON for client-side search.
    ExportSearchIndex(CliCmdExportSearchIndex),

    /// Search the topic index from the command line.
    Search(CliCmdSearch),

    /// Build the rustmax.net home page, run from the repo root.
    BuildWww(CliCmdBuildWww),
}

#[derive(clap::Args)]
struct CliCmdAgents {}

#[derive(clap::Args)]
struct CliCmdListTools {}

#[derive(clap::Args)]
struct CliCmdInstallTools {}

#[derive(clap::Args)]
struct CliCmdUpdateTools {}

#[derive(clap::Args)]
struct CliCmdUninstallTools {}

#[derive(clap::Args)]
struct CliCmdToolsStatus {}

#[derive(clap::Args)]
struct CliCmdInstallTool {
    tool: Tool,
}

#[derive(clap::Args)]
struct CliCmdUpdateTool {
    tool: Tool,
}

#[derive(clap::Args)]
struct CliCmdUninstallTool {
    tool: Tool,
}

#[derive(clap::Args)]
struct CliCmdToolStatus {
    tool: Tool,
}

#[derive(clap::Args)]
struct CliCmdPurge {
    /// Delete artifacts unused for longer than this, in hours, days or weeks: `36h`, `2d`, `1w`.
    ///
    /// Ages much under two days may delete artifacts still in use,
    /// since filesystems mounted `relatime` record reads only about once a day.
    #[arg(long, default_value = "2d", value_parser = purge::parse_age)]
    age: std::time::Duration,
    /// List what would be deleted without deleting anything.
    #[arg(short = 'n', long)]
    dry_run: bool,
}

#[derive(clap::Args)]
struct CliCmdListLibrary {}

#[derive(clap::Args)]
struct CliCmdBuildLibrary {
    book: Option<String>,
    /// Force git clone/fetch operations (by default skipped for dev speed)
    #[arg(long)]
    fetch: bool,
    /// Generate library.html with local book links (off by default during development)
    #[arg(long)]
    generate_library_page: bool,
}

#[derive(clap::Args)]
struct CliCmdRefreshLibrary {
    book: Option<String>,
}

#[derive(clap::Args)]
struct CliCmdGenerateLibraryPage {}

#[derive(clap::Args)]
struct CliCmdCheckLibraryLinks {
    /// Path to the rendered library.
    #[arg(long, default_value = "work/library")]
    library: String,
    /// List every broken link, not just the counts.
    #[arg(long)]
    verbose: bool,
}


#[derive(clap::Args)]
struct CliCmdRmxbook {
    /// Input directory containing book.toml and src/
    input: String,
    /// Output directory for rendered HTML
    output: String,
}

#[derive(clap::Args)]
struct CliCmdDoctest {
    /// Test name filter (substring match).
    filter: Option<String>,

    /// Number of test threads.
    #[arg(long)]
    test_threads: Option<usize>,

    /// Don't capture test output.
    #[arg(long)]
    nocapture: bool,

    /// Force rebuild of test crate.
    #[arg(long)]
    rebuild: bool,

    /// Run ignored tests.
    #[arg(long)]
    ignored: bool,
}

#[derive(clap::Args)]
struct CliCmdNewProject {
    /// Project name (will prompt if not provided).
    name: Option<String>,
}

#[derive(clap::Args)]
struct CliCmdWriteFmtConfig {}

#[derive(clap::Args)]
struct CliCmdWriteCargoDenyConfig {}

#[derive(clap::Args)]
struct CliCmdWriteClippyControlConfig {}

#[derive(clap::Args)]
struct CliCmdRunAllChecks {}

#[derive(clap::Args)]
struct CliCmdValidateTopics {
    /// Path to the topics directory.
    #[arg(default_value = "src/topics")]
    path: String,
}

#[derive(clap::Args)]
struct CliCmdValidateLinks {
    /// Path to the link substitution file.
    #[arg(long, default_value = "src/linksubs.json5")]
    linksubs: String,

    /// Path to the generated search index.
    #[arg(long, default_value = "work/search-index.json")]
    search_index: String,

    /// Path to the built site.
    #[arg(long, default_value = "docs")]
    site: String,
}

#[derive(clap::Args)]
struct CliCmdAddAnalytics {
    /// Path to the built site.
    #[arg(default_value = "docs")]
    site: String,
}

#[derive(clap::Args)]
struct CliCmdSummarizeTopics {
    /// Path to the topics directory.
    #[arg(default_value = "src/topics")]
    path: String,

    /// Show full topic lists (not just counts).
    #[arg(long, short)]
    verbose: bool,
}

#[derive(clap::Args)]
struct CliCmdExportSearchIndex {
    /// Path to the topics directory.
    #[arg(default_value = "src/topics")]
    path: String,

    /// Output JSON file path.
    #[arg(short, long, default_value = "work/search-index.json")]
    output: String,
}

#[derive(clap::Args)]
struct CliCmdBuildWww {
    /// Output directory.
    #[arg(default_value = "docs")]
    output: std::path::PathBuf,
}

#[derive(clap::Args)]
struct CliCmdSearch {
    /// Search query.
    query: Vec<String>,

    /// Path to search-index.json.
    #[arg(short, long, default_value = "work/search-index.json")]
    index: String,
}

#[derive(clap::Args)]
struct CliCmdBrowse {
    /// A directory in the workspace to browse.
    #[arg(default_value = ".")]
    workspace: std::path::PathBuf,
    /// Output directory. Defaults to `rmxbrowse` in the target directory.
    #[arg(short, long)]
    output: Option<std::path::PathBuf>,
    #[command(flatten)]
    browse: BrowseArgs,
}

#[derive(clap::Args)]
struct CliCmdArch {
    /// A directory in the workspace to analyze.
    #[arg(default_value = ".")]
    workspace: std::path::PathBuf,
    /// Use an existing SCIP index instead of running `rust-analyzer scip`.
    #[arg(long)]
    scip: Option<std::path::PathBuf>,
    /// Output directory for the pages, `arch.md`, and `arch.json`. Defaults to `rmxarch` in the target directory.
    #[arg(short, long)]
    output: Option<std::path::PathBuf>,
    /// Also print a text report, with this many of the highest-ranked nodes of each role.
    #[arg(long, value_name = "N", num_args = 0..=1, default_missing_value = "15")]
    report: Option<usize>,
    /// Print the architecture as markdown, as written to `arch.md`, for handing to an agent.
    #[arg(long)]
    md: bool,
    /// Print how the architecture changed since an earlier run's `arch.json`, as markdown.
    #[arg(long, value_name = "ARCH_JSON", conflicts_with = "since")]
    diff_from: Option<std::path::PathBuf>,
    /// Print how the architecture changed since a git revision, as markdown.
    ///
    /// The revision is analyzed in a temporary worktree, with the current `rmx-arch.toml`.
    /// The first run for a commit indexes it with rust-analyzer; later runs reuse the index.
    #[arg(long, value_name = "REV")]
    since: Option<String>,
}

/// Source browser options shared by `browse` and `rmxdoc-browse`.
#[derive(clap::Args)]
struct BrowseArgs {
    /// Use an existing SCIP index instead of running `rust-analyzer scip`.
    #[arg(long)]
    scip: Option<std::path::PathBuf>,
    /// Add trait and impl navigation from rustdoc JSON. Needs the pinned nightly.
    #[arg(long)]
    rustdoc: bool,
    /// Leave out files matching a `.gitignore`-style glob, like `*.expected`. Repeatable.
    #[arg(long, value_name = "GLOB")]
    exclude: Vec<String>,
}

impl BrowseArgs {
    fn config(&self, workspace: std::path::PathBuf, output: Option<std::path::PathBuf>) -> rustmax_codebrowser::Config {
        rustmax_codebrowser::Config {
            workspace,
            output,
            scip: self.scip.clone(),
            rustdoc: self.rustdoc,
            exclude: self.exclude.clone(),
            arch: false,
        }
    }
}

#[derive(clap::Args)]
struct CliCmdRmxdoc {
    /// Render existing rustdoc JSON instead of generating it.
    ///
    /// A file renders one crate.
    /// A directory renders every `*.json` file in it, with cross-crate links.
    #[arg(long, value_name = "PATH", conflicts_with_all = [
        "package", "features", "all_features", "no_default_features", "no_deps", "std",
    ])]
    json: Option<std::path::PathBuf>,
    /// Output directory.
    ///
    /// Defaults to `rmxdoc` in the workspace's target directory,
    /// or `target/rmxdoc` with `--json`.
    #[arg(short, long)]
    output: Option<std::path::PathBuf>,
    #[command(flatten)]
    selection: DocSelectionArgs,
}

#[derive(clap::Args)]
struct CliCmdRmxdocBrowse {
    /// Output directory, with the docs in `api`, the browser in `src`, and the architecture in `arch`.
    ///
    /// Defaults to `rmxdoc-browse` in the workspace's target directory.
    #[arg(short, long)]
    output: Option<std::path::PathBuf>,
    /// Leave out the architecture pages, which need a rustdoc pass with private items.
    ///
    /// Without it, that pass also gives the source browser trait and impl navigation, as `--rustdoc` does.
    #[arg(long)]
    no_arch: bool,
    #[command(flatten)]
    selection: DocSelectionArgs,
    #[command(flatten)]
    browse: BrowseArgs,
}

/// What `rmxdoc` and `rmxdoc-browse` document.
#[derive(clap::Args)]
struct DocSelectionArgs {
    /// Package to document. May be repeated. Defaults to the whole workspace.
    #[arg(short, long, value_name = "SPEC")]
    package: Vec<String>,
    /// Features to enable, space or comma separated.
    #[arg(short = 'F', long)]
    features: Vec<String>,
    /// Enable all features of the selected packages.
    #[arg(long)]
    all_features: bool,
    /// Do not enable the default features.
    #[arg(long)]
    no_default_features: bool,
    /// Document only the selected packages, not their dependencies.
    #[arg(long)]
    no_deps: bool,
    /// Also render the standard libraries.
    ///
    /// Without this, references to std, core and alloc items link to doc.rust-lang.org.
    /// Adds about 80 MB.
    /// Needs the `rust-docs-json` component of the pinned nightly.
    #[arg(long)]
    std: bool,
}

impl DocSelectionArgs {
    /// Generate rustdoc JSON for the selected packages, adding the standard libraries' with `--std`.
    fn generate_json(&self, target_dir: &std::path::Path) -> AnyResult<Vec<std::path::PathBuf>> {
        rustmax_rustdoc::check_json_toolchain()?;
        let std_json = if self.std {
            rustmax_rustdoc::std_json_files()?
        } else {
            vec![]
        };
        let selection = rmxdoc::Selection {
            packages: &self.package,
            features: &self.features,
            all_features: self.all_features,
            no_default_features: self.no_default_features,
            no_deps: self.no_deps,
        };
        let mut json = rmxdoc::generate_json(&selection, &target_dir.join("rmxdoc-json"))?;
        json.extend(std_json);
        Ok(json)
    }
}

impl CliOpts {
    fn run(&self) -> AnyResult<()> {
        match &self.cmd {
            CliCmd::Agents(cmd) => cmd.run(),

            CliCmd::ListTools(cmd) => cmd.run(),

            CliCmd::InstallTools(cmd) => cmd.run(),
            CliCmd::UpdateTools(cmd) => cmd.run(),
            CliCmd::UninstallTools(cmd) => cmd.run(),
            CliCmd::ToolsStatus(cmd) => cmd.run(),

            CliCmd::InstallTool(cmd) => cmd.run(),
            CliCmd::UpdateTool(cmd) => cmd.run(),
            CliCmd::UninstallTool(cmd) => cmd.run(),
            CliCmd::ToolStatus(cmd) => cmd.run(),

            CliCmd::ListLibrary(cmd) => cmd.run(),
            CliCmd::BuildLibrary(cmd) => cmd.run(),
            CliCmd::RefreshLibrary(cmd) => cmd.run(),
            CliCmd::GenerateLibraryPage(cmd) => cmd.run(),
            CliCmd::CheckLibraryLinks(cmd) => cmd.run(),

            CliCmd::Rmxbook(cmd) => cmd.run(),

            CliCmd::Doctest(cmd) => cmd.run(),

            CliCmd::NewProject(cmd) => cmd.run(),

            CliCmd::WriteFmtConfig(cmd) => cmd.run(),
            CliCmd::WriteCargoDenyConfig(cmd) => cmd.run(),
            CliCmd::WriteClippyControlConfig(cmd) => cmd.run(),

            CliCmd::RunAllChecks(cmd) => cmd.run(),
            CliCmd::Purge(cmd) => cmd.run(),
            CliCmd::Rmxdoc(cmd) => cmd.run(),
            CliCmd::Browse(cmd) => cmd.run(),
            CliCmd::RmxdocBrowse(cmd) => cmd.run(),
            CliCmd::Arch(cmd) => cmd.run(),
            CliCmd::ValidateTopics(cmd) => cmd.run(),
            CliCmd::ValidateLinks(cmd) => cmd.run(),
            CliCmd::AddAnalytics(cmd) => cmd.run(),
            CliCmd::SummarizeTopics(cmd) => cmd.run(),
            CliCmd::ExportSearchIndex(cmd) => cmd.run(),
            CliCmd::Search(cmd) => cmd.run(),
            CliCmd::BuildWww(cmd) => cmd.run(),
        }
    }
}

impl CliCmdAgents {
    fn run(&self) -> AnyResult<()> {
        print!("{AGENT_GUIDE}");
        Ok(())
    }
}

impl CliCmdListTools {
    fn run(&self) -> AnyResult<()> {
        for tool in enum_iterator::all::<Tool>() {
            if !tool.attrs().impl_complete {
                continue;
            }
            println!("{}", tool.attrs().display_name);
        }

        Ok(())
    }
}

impl CliCmdInstallTools {
    fn run(&self) -> AnyResult<()> {
        for tool in enum_iterator::all::<Tool>() {
            if !tool.attrs().impl_complete {
                continue;
            }
            tool.install()?;
        }
        Ok(())
    }
}

impl CliCmdUpdateTools {
    fn run(&self) -> AnyResult<()> {
        for tool in enum_iterator::all::<Tool>() {
            if !tool.attrs().impl_complete {
                continue;
            }
            tool.update()?;
        }
        Ok(())
    }
}

impl CliCmdUninstallTools {
    fn run(&self) -> AnyResult<()> {
        for tool in enum_iterator::all::<Tool>() {
            if !tool.attrs().impl_complete {
                continue;
            }
            tool.uninstall()?;
        }
        Ok(())
    }
}

impl CliCmdToolsStatus {
    fn run(&self) -> AnyResult<()> {
        let tools: Vec<Tool> = enum_iterator::all::<Tool>()
            .filter(|tool| tool.attrs().impl_complete)
            .collect();
        impls::print_reports(&impls::status_all(&tools)?)
    }
}

impl CliCmdInstallTool {
    fn run(&self) -> AnyResult<()> {
        self.tool.install()
    }
}

impl CliCmdUpdateTool {
    fn run(&self) -> AnyResult<()> {
        self.tool.update()
    }
}

impl CliCmdUninstallTool {
    fn run(&self) -> AnyResult<()> {
        self.tool.uninstall()
    }
}

impl CliCmdToolStatus {
    fn run(&self) -> AnyResult<()> {
        impls::print_reports(&impls::status_all(&[self.tool.clone()])?)
    }
}

impl CliCmdListLibrary {
    fn run(&self) -> AnyResult<()> {
        let root = &Path::new(".");
        books::list_library(root)
    }
}

impl CliCmdBuildLibrary {
    fn run(&self) -> AnyResult<()> {
        let root = &Path::new(".");
        let no_fetch = !self.fetch; // Invert the logic: fetch=false means no_fetch=true
        match self.book {
            None => books::build_library(root, no_fetch, self.generate_library_page),
            Some(ref book) => books::build_one_book(root, book, no_fetch),
        }
    }
}

impl CliCmdRefreshLibrary {
    fn run(&self) -> AnyResult<()> {
        let root = &Path::new(".");
        match self.book {
            None => books::refresh_library(root),
            Some(ref book) => books::refresh_one_book(root, book),
        }
    }
}

impl CliCmdGenerateLibraryPage {
    fn run(&self) -> AnyResult<()> {
        library_gen::generate_library_page()
    }
}

impl CliCmdCheckLibraryLinks {
    fn run(&self) -> AnyResult<()> {
        let library = Path::new(&self.library);
        if !library.is_dir() {
            bail!("no library at {}; run `just doc-library` first", library.display());
        }
        let reports = library_linkcheck::check(library)?;
        println!("{:24} {:>8} {:>8} {:>8}", "book", "checked", "missing", "anchors");
        for (book, report) in &reports {
            let anchors = report.bad.iter().filter(|b| b.missing_anchor).count();
            println!(
                "{book:24} {:>8} {:>8} {anchors:>8}",
                report.checked,
                report.bad.len() - anchors,
            );
        }
        if self.verbose {
            for report in reports.values() {
                for bad in &report.bad {
                    let what = if bad.missing_anchor { "no anchor" } else { "missing" };
                    println!("{what}: {} -> {}", bad.page, bad.link);
                }
            }
        }
        Ok(())
    }
}

impl CliCmdRmxbook {
    fn run(&self) -> AnyResult<()> {
        let input = Path::new(&self.input);
        let output = Path::new(&self.output);
        println!("Building {} -> {}", input.display(), output.display());
        rmxbook::build(input, output, None)?;
        println!("Done");
        Ok(())
    }
}

impl CliCmdDoctest {
    fn run(&self) -> AnyResult<()> {
        let doc_dir = Path::new("crates/rustmax/doc-src");
        let work_dir = Path::new("work/doctest");

        let mut test_args = vec![];
        if let Some(filter) = &self.filter {
            test_args.push(filter.clone());
        }
        if let Some(threads) = self.test_threads {
            test_args.push(format!("--test-threads={}", threads));
        }
        if self.nocapture {
            test_args.push("--nocapture".to_string());
        }
        if self.ignored {
            test_args.push("--ignored".to_string());
        }

        rustmax_doctest::run_doctests(doc_dir, work_dir, &test_args, self.rebuild)
    }
}

impl CliCmdNewProject {
    fn run(&self) -> AnyResult<()> {
        let temp_dir = rmx::tempfile::tempdir()?;

        extract_dir(&TEMPLATE_DIR, temp_dir.path())?;

        let mut cmd = std::process::Command::new("cargo");
        cmd.arg("generate")
            .arg("--path")
            .arg(temp_dir.path());

        if let Some(name) = &self.name {
            cmd.arg("--name").arg(name);
        }

        let status = cmd.status()?;
        if !status.success() {
            rmx::anyhow::bail!("cargo generate failed");
        }

        Ok(())
    }
}

fn extract_dir(dir: &Dir, dest: &Path) -> AnyResult<()> {
    for file in dir.files() {
        let path = dest.join(file.path());
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, file.contents())?;
    }
    for subdir in dir.dirs() {
        extract_dir(subdir, dest)?;
    }
    Ok(())
}

impl CliCmdWriteFmtConfig {
    fn run(&self) -> AnyResult<()> {
        // todo --force
        let contents = include_bytes!("../assets/rustfmt.toml");
        rmx::std::fs::write("rustfmt.toml", contents)?;
        Ok(())
    }
}

impl CliCmdWriteCargoDenyConfig {
    fn run(&self) -> AnyResult<()> {
        // todo --force
        let contents = include_bytes!("../assets/deny.toml");
        rmx::std::fs::write("deny.toml", contents)?;
        Ok(())
    }
}

impl CliCmdWriteClippyControlConfig {
    fn run(&self) -> AnyResult<()> {
        // todo --force
        let contents = include_bytes!("../assets/clippy-control.toml");
        rmx::std::fs::write("clippy-control.toml", contents)?;
        Ok(())
    }
}

impl CliCmdRunAllChecks {
    fn run(&self) -> AnyResult<()> {
        // cargo-clippy-control
        // cargo-fmt
        // cargo-deny
        // cargo-audit
        todo!()
    }
}

impl CliCmdValidateTopics {
    fn run(&self) -> AnyResult<()> {
        let path = Path::new(&self.path);
        println!("Loading topics from {}...", path.display());

        let index = topics::TopicIndex::load(path)?;
        let result = index.validate();
        result.print_report();

        if result.is_ok() {
            Ok(())
        } else {
            bail!("topic index validation failed")
        }
    }
}

impl CliCmdValidateLinks {
    fn run(&self) -> AnyResult<()> {
        let linksubs = Path::new(&self.linksubs);
        let site = Path::new(&self.site);

        if !site.is_dir() {
            bail!("no site at {}; run `just doc-build` first", site.display());
        }

        println!("Checking {} against {}...", linksubs.display(), site.display());

        let linksubs_report = linkcheck::check(linksubs, site)?;
        linksubs_report.print();

        let search_index = Path::new(&self.search_index);
        if !search_index.is_file() {
            bail!(
                "no search index at {}; run `just export-search-index` first",
                search_index.display()
            );
        }

        println!();
        println!("Checking {} against {}...", search_index.display(), site.display());

        let search_report = linkcheck::check_search_index(search_index, site)?;
        search_report.print();

        if linksubs_report.is_ok() && search_report.is_ok() {
            Ok(())
        } else {
            bail!("link validation failed")
        }
    }
}

impl CliCmdAddAnalytics {
    fn run(&self) -> AnyResult<()> {
        let site = Path::new(&self.site);
        let count = analytics::add_to_site(site)?;
        println!("added analytics to {count} pages under {}", site.display());
        Ok(())
    }
}

impl CliCmdSummarizeTopics {
    fn run(&self) -> AnyResult<()> {
        let path = Path::new(&self.path);
        let index = topics::TopicIndex::load(path)?;
        index.print_summary(self.verbose);
        Ok(())
    }
}

impl CliCmdPurge {
    fn run(&self) -> AnyResult<()> {
        purge::run(self.age, self.dry_run)
    }
}

impl CliCmdBuildWww {
    fn run(&self) -> AnyResult<()> {
        www::build(&self.output)
    }
}

impl CliCmdExportSearchIndex {
    fn run(&self) -> AnyResult<()> {
        let path = Path::new(&self.path);
        println!("Loading topics from {}...", path.display());

        let index = topics::TopicIndex::load(path)?;
        let result = index.validate();

        if !result.is_ok() {
            result.print_report();
            bail!("topic index validation failed");
        }

        let entries = index.export_search_index();
        println!("Generated {} search entries.", entries.len());

        // Ensure output directory exists.
        let output_path = Path::new(&self.output);
        if let Some(parent) = output_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        // Write JSON.
        let json = serde_json::to_string_pretty(&entries)?;
        std::fs::write(output_path, json)?;

        println!("Wrote search index to {}", output_path.display());
        Ok(())
    }
}

/// A search result for TOML serialization.
#[derive(serde::Serialize)]
struct SearchResult {
    name: String,
    category: String,
    brief: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    score: f64,
    match_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    match_info: Option<String>,
}

#[derive(serde::Serialize)]
struct SearchOutput {
    results: Vec<SearchResult>,
}

impl CliCmdSearch {
    fn run(&self) -> AnyResult<()> {
        let query = self.query.join(" ");
        if query.is_empty() {
            bail!("search query is required");
        }

        let index_path = Path::new(&self.index);
        if !index_path.exists() {
            bail!(
                "search index not found at {}; run `rustmax export-search-index` first",
                index_path.display()
            );
        }

        let index = search::load_index(index_path)?;
        let results = search::search(&index, &query);

        if results.is_empty() {
            println!("No results for \"{}\".", query);
            return Ok(());
        }

        // Convert to TOML-friendly output.
        let results: Vec<SearchResult> = results
            .into_iter()
            .map(|r| SearchResult {
                name: r.entry.name,
                category: r.entry.category,
                brief: r.entry.brief,
                path: r.entry.path,
                score: r.score,
                match_type: r.match_type.as_str().to_string(),
                match_info: search::format_match_info(r.matched_text.as_deref()),
            })
            .collect();

        let output = SearchOutput { results };
        let toml_str = toml::to_string_pretty(&output)
            .context("failed to serialize results as toml")?;

        print!("{}", toml_str);

        Ok(())
    }
}

impl CliCmdBrowse {
    fn run(&self) -> AnyResult<()> {
        let config = self.browse.config(self.workspace.clone(), self.output.clone());
        let (output, stats) = rustmax_codebrowser::build(&config)?;
        println!(
            "Wrote {} files and {} directories, {} symbols ({} defined in the workspace).",
            stats.files, stats.directories, stats.symbols, stats.workspace_symbols,
        );
        println!("Open {}/index.html to view.", output.display());
        Ok(())
    }
}

impl CliCmdArch {
    fn run(&self) -> AnyResult<()> {
        let config = rustmax_codebrowser::arch::Config { workspace: self.workspace.clone(), scip: self.scip.clone() };
        // Read the earlier graph first: it may be the one this run overwrites.
        let old = match (&self.diff_from, &self.since) {
            (Some(path), _) => Some(rustmax_codebrowser::arch::Arch::load(path)?),
            (None, Some(rev)) => Some(rustmax_codebrowser::arch::analyze_since(&config, rev)?),
            (None, None) => None,
        };
        let arch = rustmax_codebrowser::arch::analyze(&config)?;
        if let Some(top) = self.report {
            print!("{}", rustmax_codebrowser::arch::report(&arch, top));
        }
        let output = rustmax_codebrowser::arch::write_site(&arch, self.output.as_deref(), default())?;
        if self.md {
            print!("{}", rustmax_codebrowser::arch::markdown(&arch, default()));
        }
        if let Some(old) = &old {
            print!("{}", rustmax_codebrowser::arch::diff(old, &arch, default()));
        }
        // Keep standard output to the markdown when it is asked for.
        let status = format!(
            "Analyzed {} nodes and {} edges.\nOpen {}/system.html to view, or read {}/arch.md.",
            arch.nodes.len(),
            arch.edges.len(),
            output.display(),
            output.display()
        );
        if self.md || old.is_some() {
            eprintln!("{status}");
        } else {
            println!("{status}");
        }
        Ok(())
    }
}

impl CliCmdRmxdoc {
    fn run(&self) -> AnyResult<()> {
        match &self.json {
            Some(json_path) => {
                let output = self.output.clone().unwrap_or_else(|| "target/rmxdoc".into());
                if json_path.is_dir() {
                    println!("Loading rustdoc JSON files from {}...", json_path.display());
                    let doc_set = rustmax_rustdoc::RustDocSet::from_json_dir(json_path)?
                        .output_dir(output.clone());
                    render_doc_set(&doc_set, &output)?;
                    println!("Done. Each crate's docs start at {}/<crate>/index.html.", output.display());
                    Ok(())
                } else {
                    println!("Loading rustdoc JSON from {}...", json_path.display());
                    let doc = rustmax_rustdoc::RustDoc::from_json(json_path)?
                        .output_dir(output.clone());
                    println!("Rendering to {}...", output.display());
                    doc.render()?;
                    let crate_name = doc.krate.index.get(&doc.krate.root)
                        .and_then(|root| root.name.as_deref())
                        .expect("the crate root has a name");
                    println!("Done. Open {} to view.", output.join(crate_name).join("index.html").display());
                    Ok(())
                }
            }
            None => {
                let workspace = rmxdoc::workspace()?;
                let target_dir = &workspace.target_directory;
                let output = self.output.clone().unwrap_or_else(|| target_dir.join("rmxdoc"));
                let json = self.selection.generate_json(target_dir)?;

                println!("Loading {} rustdoc JSON files...", json.len());
                let doc_set = rustmax_rustdoc::RustDocSet::from_json_files(&json)?
                    .output_dir(output.clone());
                render_doc_set(&doc_set, &output)?;

                println!("Done. Open:");
                for name in &workspace.member_crates {
                    if doc_set.crates.contains_key(name) {
                        println!("  {}", output.join(name).join("index.html").display());
                    }
                }
                Ok(())
            }
        }
    }
}

impl CliCmdRmxdocBrowse {
    fn run(&self) -> AnyResult<()> {
        let workspace = rmxdoc::workspace()?;
        let output = self.output.clone()
            .unwrap_or_else(|| workspace.target_directory.join("rmxdoc-browse"));
        let api = output.join("api");
        let src = output.join("src");

        // The browser's files are walked first, so the docs know which have pages.
        // The architecture is analyzed with the browser, sharing its index and rustdoc pass.
        let mut config = self.browse.config(".".into(), Some(src.clone()));
        config.arch = !self.no_arch;
        let browser = rustmax_codebrowser::prepare(&config)?;
        let json = self.selection.generate_json(&workspace.target_directory)?;

        println!("Loading {} rustdoc JSON files...", json.len());
        let doc_set = rustmax_rustdoc::RustDocSet::from_json_files(&json)?
            .output_dir(api.clone())
            .source_links(rustmax_rustdoc::SourceLinks {
                workspace_root: browser.workspace_root().to_path_buf(),
                base_url: "../src/".to_string(),
                files: browser.rendered_files(),
            });
        let index = doc_set.build_global_index()?;
        println!("Found {} crates.", doc_set.crates.len());
        println!("Rendering docs to {}...", api.display());
        doc_set.render_with_index(&index)?;

        let docs = rustmax_codebrowser::Docs { index: &index, base_url: "../api/".to_string() };

        // The architecture, from the browser's SCIP index, linked to the docs and the source,
        // which link back to it.
        let arch_links = if let Some(arch) = browser.arch() {
            let arch_dir = output.join("arch");
            let paths: std::collections::HashSet<&str> = arch.nodes.iter().map(|n| n.path.as_str()).collect();
            // The browser and the architecture are siblings, so the docs are at the same relative URLs.
            let links = rustmax_codebrowser::arch::Links {
                source: Some("../src/".to_string()),
                docs: browser.doc_urls(&docs, &paths),
                home: Some("../index.html".to_string()),
            };
            rustmax_codebrowser::arch::write_site_linked(arch, &arch_dir, default(), &links)?;
            println!("Wrote the architecture of {} nodes to {}.", arch.nodes.len(), arch_dir.display());
            Some(rustmax_codebrowser::ArchLinks {
                base_url: "../arch/".to_string(),
                pages: rustmax_codebrowser::arch::node_pages(arch, default()),
            })
        } else {
            None
        };
        let stats = browser.render(Some(&docs), arch_links.as_ref())?;
        println!(
            "Wrote a browser of {} files, {} symbols ({} defined in the workspace).",
            stats.files, stats.symbols, stats.workspace_symbols,
        );

        let crates: Vec<&String> = workspace.member_crates.iter()
            .filter(|name| doc_set.crates.contains_key(*name))
            .collect();
        let index_path = output.join("index.html");
        std::fs::write(&index_path, rmxdoc_browse_index(&workspace_name(&browser), &crates, !self.no_arch))
            .with_context(|| format!("failed to write {}", index_path.display()))?;
        println!("Done. Open {}", index_path.display());
        Ok(())
    }
}

fn workspace_name(browser: &rustmax_codebrowser::Prepared) -> String {
    browser.workspace_root().file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "workspace".to_string())
}

/// The landing page of `rmxdoc-browse` output, linking each crate's docs, the source, and the architecture.
fn rmxdoc_browse_index(workspace: &str, crates: &[&String], arch: bool) -> String {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let mut items = String::new();
    for name in crates {
        let name = escape(name);
        items.push_str(&format!("<li><a href=\"api/{name}/index.html\">{name}</a></li>\n"));
    }
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{workspace}</title>\n\
         <link rel=\"stylesheet\" href=\"api/rustmax-themes.css\">\n\
         <link rel=\"stylesheet\" href=\"api/rustdoc.css\">\n\
         </head>\n<body>\n<main>\n<h1>{workspace}</h1>\n\
         <p><a href=\"src/index.html\">Source</a>{arch}</p>\n\
         <h2>API docs</h2>\n<ul>\n{items}</ul>\n</main>\n</body>\n</html>\n",
        workspace = escape(workspace),
        arch = if arch { " | <a href=\"arch/system.html\">Architecture</a>" } else { "" },
    )
}

fn render_doc_set(doc_set: &rustmax_rustdoc::RustDocSet, output: &Path) -> AnyResult<()> {
    println!("Found {} crates.", doc_set.crates.len());
    println!("Rendering to {}...", output.display());
    doc_set.render()?;
    Ok(())
}
