//! Finds testbenches, what they test, and the files needed to compile them.

use openhighway_core::{
    InspectTestbenchesRequest, InspectTestbenchesResponse, Result, TestbenchInfo,
};
use openhighway_workspace::{ProjectDirs, Workspace, is_legacy, is_verilog, is_verilog_header};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};

use crate::classify::{File, Kind, classify, dependencies, is_included, sort_by_dependency, stem};
use crate::lexer::{is_identifier, tokens};
use crate::preprocess::View;
use crate::scan::{is_rtl, read};

/// Names in `$test$plusargs("NAME")` and `$value$plusargs("NAME=%d", …)`.
fn plusargs(tokens: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for call in tokens.windows(3) {
        if !["$test$plusargs", "$value$plusargs"].contains(&call[0]) || call[1] != "(" {
            continue;
        }
        let Some(text) = call[2].strip_prefix('"') else {
            continue;
        };
        let end = text.find(['=', '%', '"']).unwrap_or(text.len());
        let name = text[..end].trim();
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.into());
        }
    }
    names
}

/// All files, as a simulator sees them.
struct Files<'a> {
    files: Vec<File<'a>>,
    kinds: Vec<Kind>,
    /// Whether the project lists a file.
    is_listed: Vec<bool>,
    /// Files by what they declare. The same module may be in several files.
    modules: HashMap<&'a str, Vec<usize>>,
    packages: HashMap<&'a str, Vec<usize>>,
    /// Only files that have nothing but macros, and are compiled before the others.
    macros: HashMap<&'a str, Vec<usize>>,
}

/// How many directories two paths have in common.
fn common_dirs(a: &str, b: &str) -> usize {
    let pairs = a.split('/').zip(b.split('/'));
    pairs.take_while(|(a, b)| a == b).count()
}

/// Files needed for something. Each module comes from one file only.
#[derive(Default, Clone)]
struct Closure<'a> {
    files: Vec<usize>,
    /// Read together with the files that include them, so that they must not be compiled.
    included: HashSet<usize>,
    modules: HashSet<&'a str>,
    packages: HashSet<&'a str>,
    macros: HashSet<&'a str>,
    /// Instantiated, but in none of the files.
    unknown: Vec<&'a str>,
}

impl<'a> Files<'a> {
    fn new(files: Vec<File<'a>>, kinds: Vec<Kind>, is_listed: Vec<bool>) -> Self {
        let mut modules: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut packages: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut macros: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, file) in files.iter().enumerate() {
            for module in &file.source.modules {
                modules.entry(module.name).or_default().push(i);
            }
            for (package, _) in &file.source.packages {
                packages.entry(package).or_default().push(i);
            }
            let has_others = !file.source.modules.is_empty() || !file.source.packages.is_empty();
            if is_verilog(file.path) && !has_others {
                for name in file.source.defines.keys() {
                    macros.entry(name).or_default().push(i);
                }
            }
        }
        Self {
            files,
            kinds,
            is_listed,
            modules,
            packages,
            macros,
        }
    }

    /// Whether a name is that of an interface or program.
    fn is_interface(&self, name: &str) -> bool {
        let declares = |file: &usize| {
            let mut modules = self.files[*file].source.modules.iter();
            modules.any(|m| m.name == name && m.is_other)
        };
        let files = self.modules.get(name);
        files.is_some_and(|files| files.iter().any(declares))
    }

    /// The best of several files that declare the same.
    fn choose(&self, candidates: &[usize], user: usize, closure: &Closure) -> Option<usize> {
        let user = self.files[user].path;
        let rank = |file: &&usize| {
            let file = **file;
            let source = &self.files[file].source;
            let path = self.files[file].path;
            let is_known = |name: &str| closure.modules.contains(name);
            let conflicts = source.modules.iter().filter(|m| is_known(m.name)).count();
            let shared = common_dirs(path, user);
            let kind = match self.kinds[file] {
                Kind::Rtl => 0,
                Kind::Helper => 1,
                Kind::Testbench => 2,
            };
            (
                conflicts,
                !self.is_listed[file],
                is_legacy(path),
                kind,
                Reverse(shared),
                file,
            )
        };
        candidates.iter().min_by_key(rank).copied()
    }

    /// Whether a testbench needs files that the project lists. Another design may have modules with the
    /// same names. A testbench that is closer to those is for that one.
    fn is_for_listed(&self, testbench: usize, dut: Option<&str>, closure: &Closure) -> bool {
        let is_listed = |file: &usize| self.is_listed[*file];
        let versions = dut.and_then(|dut| self.modules.get(dut));
        let versions = versions.map_or(&[][..], Vec::as_slice);
        let path = self.files[testbench].path;
        let closeness = |file: &usize| common_dirs(self.files[*file].path, path);
        let own = versions.iter().filter(|file| is_listed(file));
        let own = own.map(closeness).max();
        let is_closer = own.is_some() && versions.iter().map(closeness).max() > own;
        closure.files.iter().chain(&closure.included).any(is_listed) && !is_closer
    }

    /// Whether the file of a module is part of the design.
    fn is_design(&self, name: &str, user: usize) -> bool {
        let candidates = self.modules.get(name).map_or(&[][..], Vec::as_slice);
        let file = self.choose(candidates, user, &Closure::default());
        file.is_some_and(|file| self.kinds[file] == Kind::Rtl) && !self.is_interface(name)
    }

    /// Adds a file with everything that it needs.
    fn add_file(&self, closure: &mut Closure<'a>, file: usize) {
        let mut pending = VecDeque::new();
        self.enter(closure, file, true, &mut pending);
        self.finish(closure, pending);
    }

    /// Adds a module that a file instantiates, with everything that it needs.
    fn add_module(&self, closure: &mut Closure<'a>, name: &'a str, user: usize) {
        self.finish(closure, [(user, Need::Module(name))].into());
    }

    fn enter(
        &self,
        closure: &mut Closure<'a>,
        file: usize,
        is_compiled: bool,
        pending: &mut VecDeque<(usize, Need<'a>)>,
    ) {
        if closure.files.contains(&file) || closure.included.contains(&file) {
            return;
        }
        // Headers are listed as well, because their directories have to be searched.
        if is_compiled || is_verilog_header(self.files[file].path) {
            closure.files.push(file);
        }
        if !is_compiled {
            closure.included.insert(file);
        }
        let source = &self.files[file].source;
        closure
            .modules
            .extend(source.modules.iter().map(|m| m.name));
        closure.packages.extend(source.packages.iter().map(|p| p.0));
        closure.macros.extend(source.defines.keys());
        self.enter_includes(closure, file, pending);
        pending.extend(source.macros.iter().map(|name| (file, Need::Macro(name))));
        let packages = source.references.iter();
        pending.extend(packages.map(|name| (file, Need::Package(name))));
        for module in &source.modules {
            // Types of ports are among the names that may be modules.
            let mut interfaces: Vec<&str> = module.uses.iter().copied().collect();
            interfaces.retain(|name| self.is_interface(name));
            interfaces.sort_unstable();
            let names = interfaces
                .into_iter()
                .chain(module.instances.iter().copied());
            pending.extend(names.map(|name| (file, Need::Module(name))));
        }
    }

    /// Adds what a file includes. That is compiled as part of the file.
    fn enter_includes(
        &self,
        closure: &mut Closure<'a>,
        file: usize,
        pending: &mut VecDeque<(usize, Need<'a>)>,
    ) {
        for include in &self.files[file].source.includes {
            let candidates: Vec<usize> = (0..self.files.len())
                .filter(|i| *i != file && is_included(self.files[*i].path, include))
                .collect();
            if let Some(best) = self.choose(&candidates, file, closure) {
                self.enter(closure, best, false, pending);
            }
        }
    }

    fn finish(&self, closure: &mut Closure<'a>, mut pending: VecDeque<(usize, Need<'a>)>) {
        while let Some((user, need)) = pending.pop_front() {
            let (known, declared, name) = match need {
                Need::Module(name) => (&closure.modules, &self.modules, name),
                Need::Package(name) => (&closure.packages, &self.packages, name),
                Need::Macro(name) => (&closure.macros, &self.macros, name),
            };
            if known.contains(name) {
                continue;
            }
            let candidates = declared.get(name).map_or(&[][..], Vec::as_slice);
            match self.choose(candidates, user, closure) {
                Some(file) => self.enter(closure, file, true, &mut pending),
                None if matches!(need, Need::Module(_)) && !closure.unknown.contains(&name) => {
                    closure.unknown.push(name);
                }
                None => {}
            }
        }
    }

    /// Puts files into the order that they are compiled in: headers and macros, packages,
    /// interfaces, and the rest in the order that it was found.
    fn sorted(&self, files: &[usize], dependencies: &[Vec<usize>]) -> Vec<usize> {
        let is_macros = |i: usize| {
            self.files[i].source.defines.keys().any(|name| {
                let files = self.macros.get(name);
                files.is_some_and(|files| files.contains(&i))
            })
        };
        let group = |i: &usize| {
            let source = &self.files[*i].source;
            if is_verilog_header(self.files[*i].path) {
                0
            } else if is_macros(*i) {
                1
            } else if !source.packages.is_empty() {
                2
            } else if !source.modules.is_empty() && source.modules.iter().all(|m| m.is_other) {
                3
            } else {
                4
            }
        };
        let mut files = files.to_vec();
        files.sort_by_key(group);
        let first_module = files.iter().position(|i| group(i) == 4);
        let modules = files.split_off(first_module.unwrap_or(files.len()));
        let mut sorted = sort_by_dependency(&files, dependencies);
        sorted.extend(modules);
        sorted
    }

    fn paths(&self, files: &[usize]) -> Vec<String> {
        files.iter().map(|i| self.files[*i].path.into()).collect()
    }
}

#[derive(Clone, Copy)]
enum Need<'a> {
    Module(&'a str),
    Package(&'a str),
    Macro(&'a str),
}

/// What a testbench is named after: `tb_fifo`, `fifo_tb` and `fifo_testbench` test `fifo`.
fn tested_name(testbench: &str) -> Option<String> {
    let name = testbench.to_ascii_lowercase();
    let name = ["tb_", "test_", "testbench_"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .or_else(|| {
            let suffixes = ["_tb", "_test", "_testbench"];
            suffixes.iter().find_map(|suffix| name.strip_suffix(suffix))
        })?;
    Some(name.into())
}

/// The module that a testbench is for.
fn find_dut<'a>(
    files: &Files<'a>,
    testbench: usize,
    top: Option<&str>,
    project_top: &str,
) -> Option<&'a str> {
    let own = &files.files[testbench].source.modules;
    let own_names: HashSet<&str> = own.iter().map(|m| m.name).collect();
    let mut level: Vec<(usize, &str)> = Vec::new();
    for module in own {
        level.extend(module.instances.iter().map(|name| (testbench, *name)));
    }
    let mut seen: HashSet<&str> = own_names;
    // The design may be inside of a module that only simulations use.
    loop {
        level.retain(|(_, name)| seen.insert(name));
        if level.is_empty() {
            return None;
        }
        let designs = level
            .iter()
            .filter(|(user, name)| files.is_design(name, *user));
        let named: Vec<String> = [Some(stem(files.files[testbench].path).as_str()), top]
            .into_iter()
            .flatten()
            .filter_map(tested_name)
            .collect();
        let rank = |(position, (user, name)): &(usize, &(usize, &'a str))| {
            let mut closure = Closure::default();
            files.add_module(&mut closure, name, *user);
            (
                named.iter().any(|named| name.eq_ignore_ascii_case(named)),
                *name == project_top,
                closure.files.len(),
                Reverse(*position),
            )
        };
        if let Some((_, (_, name))) = designs.enumerate().max_by_key(rank) {
            return Some(name);
        }
        let mut next = Vec::new();
        for (user, name) in &level {
            let candidates = files.modules.get(name).map_or(&[][..], Vec::as_slice);
            let Some(file) = files.choose(candidates, *user, &Closure::default()) else {
                continue;
            };
            let modules = files.files[file].source.modules.iter();
            for module in modules.filter(|m| m.name == *name) {
                next.extend(module.instances.iter().map(|name| (file, *name)));
            }
        }
        level = next;
    }
}

/// Finds the testbenches of a project: those that it lists, and those in its directory. Testbenches of
/// other projects in the same workspace are left out. For each one, tells the module that it
/// tests, and the files to compile it with: every module once, even if the workspace has several
/// versions of it.
pub fn inspect_testbenches(
    workspace: &Workspace,
    request: &InspectTestbenchesRequest,
) -> Result<InspectTestbenchesResponse> {
    let project = &request.project;
    let mut paths: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |path: String| {
        if is_rtl(&path) || is_verilog(&path) {
            if seen.insert(path.clone()) {
                paths.push(path);
            }
        }
    };
    let below = |dir: &str| -> Result<Vec<String>> {
        let entries = workspace.tree(dir)?.into_iter();
        Ok(entries.filter(|e| !e.is_dir).map(|e| e.path).collect())
    };
    let normalized = |files: &[String]| -> Vec<String> {
        // What is outside of the workspace, or on a server, is not known here.
        let files = files.iter().filter(|f| workspace.locate(f).is_ok());
        files
            .filter_map(|f| workspace.relative_path(f).ok())
            .collect()
    };
    let sources = normalized(&project.source_files);
    let sim_files = normalized(&project.sim_files);
    let mut extra_files = Vec::new();
    for path in request.extra_paths.iter().map(|p| p.trim()) {
        if path.is_empty() {
            continue;
        }
        match workspace.is_dir(path)? {
            true => extra_files.extend(below(path)?),
            false => extra_files.push(workspace.relative_path(path)?),
        }
    }
    let listed: Vec<String> = sources.iter().chain(&sim_files).cloned().collect();
    let dirs = ProjectDirs::find(workspace, &project.id, &listed)?;
    listed.iter().cloned().for_each(&mut add);
    extra_files.iter().cloned().for_each(&mut add);
    // Designs may share files, but not those of another project.
    let others = below("")?.into_iter().filter(|path| !dirs.is_foreign(path));
    others.for_each(&mut add);

    let mut texts = Vec::new();
    for path in &paths {
        texts.push(read(workspace, path)?);
    }
    // What belongs to the design is decided by what synthesis sees of it.
    let files = |view: View| -> Vec<File> {
        let files = paths.iter().zip(&texts);
        files.map(|(p, t)| File::with_view(p, t, view)).collect()
    };
    let seen_by_synthesis = files(View::Synthesis);
    let mut kinds = classify(&seen_by_synthesis, &dependencies(&seen_by_synthesis));
    for (path, kind) in paths.iter().zip(&mut kinds) {
        match kind {
            Kind::Helper if sources.contains(path) => *kind = Kind::Rtl,
            Kind::Rtl if sim_files.contains(path) => *kind = Kind::Helper,
            _ => {}
        }
    }
    let files = files(View::Simulation);
    let dependencies = dependencies(&files);
    let is_listed = paths
        .iter()
        .map(|p| sources.contains(p) || sim_files.contains(p));
    let files = Files::new(files, kinds, is_listed.collect());

    // Other designs, which may have no project yet, can be next to that of the project, unless it has a
    // directory of its own.
    let is_alone = dirs.is_exclusive() && !dirs.dir().is_empty();
    let has_rtl = sources.iter().any(|path| is_verilog(path));
    let mut testbenches: Vec<TestbenchInfo> = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        debug_assert_eq!(path, files.files[i].path);
        let is_given = listed.contains(path) || extra_files.contains(path);
        let is_near = dirs.has(path);
        if !(is_given || is_near || !is_alone)
            || !is_testbench(&files, i, &sim_files, &extra_files, &dependencies)
        {
            continue;
        }
        let (info, closure) = inspect(&files, i, &texts[i], request, &dependencies);
        let is_own = match (is_near, is_alone) {
            (true, true) => true,
            // Without a known design, only the place can tell.
            (true, false) if !has_rtl || info.target_dut.is_none() => true,
            _ => files.is_for_listed(i, info.target_dut.as_deref(), &closure),
        };
        if is_given || is_own {
            testbenches.push(info);
        }
    }
    testbenches.sort_by_cached_key(|info| {
        let is_for_top = info.target_dut.as_deref() == Some(project.top_module.as_str());
        (
            info.is_legacy,
            !is_for_top,
            !sim_files.contains(&info.path),
            info.path.clone(),
        )
    });
    Ok(InspectTestbenchesResponse { testbenches })
}

fn is_testbench(
    files: &Files,
    file: usize,
    sim_files: &[String],
    extra_files: &[String],
    dependencies: &[Vec<usize>],
) -> bool {
    let path = files.files[file].path;
    let mut modules = files.files[file]
        .source
        .modules
        .iter()
        .filter(|m| !m.is_other);
    if is_verilog_header(path) || modules.clone().next().is_none() {
        return false;
    }
    if files.kinds[file] == Kind::Testbench {
        // Parts of other testbenches have similar names, but ports.
        let has_users = dependencies.iter().any(|needed| needed.contains(&file));
        return !has_users || modules.any(|m| m.ports.is_empty());
    }
    // Nobody would list these without wanting to run one of them.
    let is_given = |list: &[String]| list.iter().any(|given| given == path);
    (is_given(sim_files) || is_given(extra_files))
        && modules.any(|m| m.ports.is_empty() && !m.instances.is_empty())
}

/// Also returns the files that a testbench needs.
fn inspect<'a>(
    files: &Files<'a>,
    testbench: usize,
    code: &str,
    request: &InspectTestbenchesRequest,
    dependencies: &[Vec<usize>],
) -> (TestbenchInfo, Closure<'a>) {
    let project = &request.project;
    let file = &files.files[testbench];
    let top_module = testbench_top(code);
    let mut instantiated_modules: Vec<String> = Vec::new();
    for name in file.source.modules.iter().flat_map(|m| &m.instances) {
        if !files.is_interface(name) && !instantiated_modules.iter().any(|m| m == name) {
            instantiated_modules.push(name.to_string());
        }
    }
    let dut = find_dut(files, testbench, top_module.as_deref(), &project.top_module);

    // The files of the design come first. They decide which version of a module is used.
    let mut closure = Closure::default();
    closure
        .modules
        .extend(file.source.modules.iter().map(|m| m.name));
    let mut included = VecDeque::new();
    files.enter_includes(&mut closure, testbench, &mut included);
    if let Some(dut) = dut {
        files.add_module(&mut closure, dut, testbench);
    }
    let design = closure.files.clone();
    files.finish(&mut closure, included);
    files.add_file(&mut closure, testbench);
    closure.files.retain(|i| *i != testbench);
    let is_source = |i: &usize| design.contains(i) || files.kinds[*i] == Kind::Rtl;
    let (sources, helpers): (Vec<usize>, Vec<usize>) =
        closure.files.iter().partition(|i| is_source(i));

    let mut recommended_sources = files.paths(&files.sorted(&sources, dependencies));
    if dut.is_none() && !closure.unknown.is_empty() {
        // The module may be in a file that cannot be read here.
        let sources = project.source_files.iter();
        recommended_sources = sources
            .filter(|f| is_verilog(f) || is_verilog_header(f))
            .filter(|f| *f != file.path)
            .cloned()
            .collect();
    }
    let tokens = tokens(code);
    let info = TestbenchInfo {
        path: file.path.into(),
        top_module,
        target_dut: dut.map(String::from),
        instantiated_modules,
        recommended_sources,
        recommended_helpers: files.paths(&files.sorted(&helpers, dependencies)),
        is_legacy: is_legacy(file.path),
        has_dumpfile: tokens
            .iter()
            .any(|token| ["$dumpfile", "$dumpvars"].contains(token)),
        detected_plusargs: plusargs(&tokens),
    };
    (info, closure)
}

/// The module of a testbench that no other one in the file uses. Among several, one without ports
/// is preferred, then one that is named like a testbench, then the last one. `code` is without
/// comments.
pub fn testbench_top(code: &str) -> Option<String> {
    let tokens = tokens(code);
    let mut modules: Vec<(&str, usize)> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        if *token == "module" {
            let mut names =
                (i + 1..tokens.len()).filter(|j| !["automatic", "static"].contains(&tokens[*j]));
            if let Some(name) = names.next().filter(|j| is_identifier(tokens[*j])) {
                modules.push((tokens[name], name));
            }
        }
    }
    // Instances look like `name instance (` or `name #(`. Hierarchical names and `$dumpvars(0, name)`
    // are no uses, neither is `endmodule : name`.
    let is_used = |name: &str, at: usize| {
        tokens.iter().enumerate().any(|(i, token)| {
            let next = tokens.get(i + 1);
            *token == name
                && i != at
                && next.is_some_and(|next| *next == "#" || is_identifier(next))
                && i.checked_sub(1)
                    .is_none_or(|before| ![":", "::"].contains(&tokens[before]))
        })
    };
    let has_ports = |at: usize| match tokens.get(at + 1..) {
        Some(["(", ")", ..] | [";", ..]) => false,
        // Parameters are usual for testbenches as well.
        Some(["#", ..]) => false,
        _ => true,
    };
    let looks_like_testbench = |name: &str| {
        let name = name.to_ascii_lowercase();
        name.contains("tb") || name.contains("test") || name.contains("bench")
    };
    let unused = modules.iter().filter(|(name, at)| !is_used(name, *at));
    let best = unused.max_by_key(|(name, at)| (!has_ports(*at), looks_like_testbench(name), *at));
    best.map(|(name, _)| name.to_string())
}
