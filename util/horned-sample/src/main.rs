//! horned-sample: deterministic, entity-based sampling of OWL ontologies.
//!
//! Used by the OBO Dashboard to run ROBOT on a manageable subset of very large
//! ontologies. See `util/horned-sample/README.md` for the sampling rules.
//!
//! Usage:
//!   horned-sample sample   <input> <output> --rate <per_mille> [--format <fmt>]
//!                          [--state <prefix>] [--max-new <n>]
//!   horned-sample entities <input> <entities.txt>
//!
//! The sample is written in the input's format unless --format says otherwise
//! (owl = RDF/XML, ttl, nt, owx, ofn): the dashboard's FP2 check reports the
//! syntax ROBOT sees, so it must be the source's.
//!
//! With --state, `<prefix>-entities.txt` lists the entities of the release
//! sampled last and `<prefix>-entities-baseline.txt` those of the release
//! before it; entities not in the baseline count as new.
//!
//! `sample` prints a one-line JSON summary on stdout.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::process::ExitCode;

use curie::PrefixMapping;
use horned_owl::io::{
    detect_format, ofn, owx, rdf, ParserConfiguration, ParserOutput, RDFParserConfiguration,
    ResourceType,
};
use horned_owl::model::*;
use horned_owl::ontology::component_mapped::ComponentMappedOntology;
use horned_owl::ontology::set::SetOntology;
use horned_owl::visitor::immutable::{Visit, Walk};
use rustc_hash::{FxHashMap, FxHashSet};

type Error = Box<dyn std::error::Error>;
type Iri = IRI<RcStr>;

const ENTITIES_HEADER: &str = "# horned-sample entities";
const VERSION_PREFIX: &str = "# version: ";

// ---------------------------------------------------------------------------
// Formats and IO
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    RdfXml,
    Turtle,
    NTriples,
    Owx,
    Ofn,
}

impl Format {
    fn parse(s: &str) -> Result<Format, Error> {
        Ok(match s {
            "owl" | "rdf" | "rdfxml" | "xml" => Format::RdfXml,
            "ttl" | "turtle" => Format::Turtle,
            "nt" | "ntriples" => Format::NTriples,
            "owx" => Format::Owx,
            "ofn" => Format::Ofn,
            _ => return Err(format!("unknown format {s}: use owl, ttl, nt, owx or ofn").into()),
        })
    }

    fn name(self) -> &'static str {
        match self {
            Format::RdfXml => "RDF/XML",
            Format::Turtle => "Turtle",
            Format::NTriples => "N-Triples",
            Format::Owx => "OWL/XML",
            Format::Ofn => "OWL functional syntax",
        }
    }
}

struct Loaded {
    ont: SetOntology<RcStr>,
    format: Format,
    /// Prefixes of OWL/XML and functional-syntax input, written back out.
    prefixes: Option<PrefixMapping>,
}

/// Parse an ontology in any format horned-owl can detect from its content.
fn read_ontology(path: &str) -> Result<Loaded, Error> {
    let mut head = Vec::with_capacity(8192);
    File::open(path)?.take(8192).read_to_end(&mut head)?;
    let (kind, rdf_format) =
        detect_format(&head).ok_or_else(|| format!("cannot detect the format of {path}"))?;

    let mut r = BufReader::new(File::open(path)?);
    let config = ParserConfiguration::default();
    let (format, parsed): (Format, ParserOutput<RcStr, RcAnnotatedComponent>) = match kind {
        ResourceType::RDF => {
            let format = match rdf_format.map(|f| f.file_extension()) {
                Some("ttl") => Format::Turtle,
                Some("nt") => Format::NTriples,
                _ => Format::RdfXml,
            };
            let config = RDFParserConfiguration { common: config, format: rdf_format };
            (format, ParserOutput::rdf(rdf::reader::read(&mut r, config)?))
        }
        ResourceType::OWX => (Format::Owx, ParserOutput::owx(owx::reader::read(&mut r, config)?)),
        ResourceType::OFN => (Format::Ofn, ParserOutput::ofn(ofn::reader::read(&mut r, config)?)),
        _ => return Err(format!("{path}: only RDF, OWL/XML and functional syntax are supported").into()),
    };

    let (ont, prefixes, incomplete) = parsed.decompose();
    if let Some(inc) = incomplete {
        let detail: String = format!("{inc:?}").chars().take(500).collect();
        eprintln!("horned-sample: warning: incomplete RDF parse of {path} (some triples were not understood): {detail}...");
    }
    Ok(Loaded { ont, format, prefixes })
}

fn write_ontology(
    path: &str,
    ont: &ComponentMappedOntology<RcStr, RcAnnotatedComponent>,
    format: Format,
    prefixes: Option<&PrefixMapping>,
) -> Result<(), Error> {
    let w = BufWriter::new(File::create(path)?);
    let mut w = match format {
        Format::RdfXml => rdf::writer::write(w, ont, prefixes)?,
        Format::Turtle => rdf::writer::write_to_rdf_format(w, ont, "ttl")?,
        Format::NTriples => rdf::writer::write_to_rdf_format(w, ont, "nt")?,
        Format::Owx => owx::writer::write(w, ont, prefixes)?,
        Format::Ofn => ofn::writer::write(w, ont, prefixes)?,
    };
    w.flush()?;
    Ok(())
}

/// What one pass over the ontology finds.
struct Scan {
    version: Option<String>,
    /// Classes and named individuals: the units we sample.
    all: FxHashSet<Iri>,
    /// Declared properties, whose annotations are always kept, even when the
    /// IRI also names a class or individual (punning).
    properties: FxHashSet<Iri>,
}

fn scan(ont: &SetOntology<RcStr>) -> Scan {
    let mut s = Scan { version: None, all: FxHashSet::default(), properties: FxHashSet::default() };
    for ac in ont.iter() {
        match &ac.component {
            Component::OntologyID(OntologyID { viri: Some(v), .. }) => s.version = Some(v.to_string()),
            Component::DeclareClass(DeclareClass(Class(i)))
            | Component::DeclareNamedIndividual(DeclareNamedIndividual(NamedIndividual(i))) => {
                s.all.insert(i.clone());
            }
            Component::DeclareObjectProperty(DeclareObjectProperty(ObjectProperty(i)))
            | Component::DeclareDataProperty(DeclareDataProperty(DataProperty(i)))
            | Component::DeclareAnnotationProperty(DeclareAnnotationProperty(AnnotationProperty(i))) => {
                s.properties.insert(i.clone());
            }
            _ => {}
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Entity lists
// ---------------------------------------------------------------------------

/// Written to a temporary file and renamed into place, so an interrupted
/// write never leaves a partial list that would pass for a complete one.
fn write_entities(path: &str, version: Option<&str>, ents: &FxHashSet<Iri>) -> Result<(), Error> {
    let mut sorted: Vec<&str> = ents.iter().map(|i| i.as_ref()).collect();
    sorted.sort_unstable();
    let tmp = format!("{path}.tmp");
    let mut w = BufWriter::new(File::create(&tmp)?);
    writeln!(w, "{ENTITIES_HEADER}")?;
    writeln!(w, "{VERSION_PREFIX}{}", version.unwrap_or(""))?;
    for e in sorted {
        writeln!(w, "{e}")?;
    }
    w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// The version recorded in an entity list: None if there is no list,
/// Some(None) if it records no version.
fn list_version(path: &str) -> Option<Option<String>> {
    let f = File::open(path).ok()?;
    let version = BufReader::new(f)
        .lines()
        .take(2)
        .map_while(Result::ok)
        .find_map(|l| l.strip_prefix(VERSION_PREFIX).map(|v| v.trim().to_string()))
        .filter(|v| !v.is_empty());
    Some(version)
}

fn read_entities(path: &str) -> Result<FxHashSet<String>, Error> {
    let mut out = FxHashSet::default();
    for line in BufReader::new(File::open(path)?).lines() {
        let line = line?;
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') {
            out.insert(line.to_string());
        }
    }
    Ok(out)
}

/// Pick the entity list of the previous release, rotating last run's list
/// into place when this is a new release. The version comes from the parsed
/// ontology, so it is compared exactly as it was recorded.
fn choose_baseline(prefix: &str, version: Option<&str>) -> Result<(Option<String>, String), Error> {
    let Some(version) = version else {
        return Ok((None, "none: the ontology has no version IRI".into()));
    };
    let current = format!("{prefix}-entities.txt");
    let baseline = format!("{prefix}-entities-baseline.txt");
    if let Some(stored) = list_version(&current) {
        if stored.as_deref() != Some(version) {
            // New release: last run's list describes the previous release.
            fs::rename(&current, &baseline)?;
        }
    }
    match list_version(&baseline) {
        Some(v) if v.as_deref() != Some(version) => {
            let source = format!("release {}", v.as_deref().unwrap_or("without version IRI"));
            Ok((Some(baseline), source))
        }
        _ => Ok((None, "none: no earlier release seen".into())),
    }
}

// ---------------------------------------------------------------------------
// Sampling
// ---------------------------------------------------------------------------

/// 64-bit FNV-1a. Unlike std's DefaultHasher it is fixed forever, so the
/// same IRI lands in the same bucket across Rust versions and machines.
fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Thresholded rather than `hash % n == 0`: raising the rate only ever adds
/// entities to the sample, it never swaps existing ones out.
fn in_hash_sample(iri: &str, per_mille: u64) -> bool {
    fnv1a(iri) % 1000 < per_mille
}

/// Which new entities to include: all of them, or, past `max_new`, the
/// `max_new` with the lowest hashes. Deterministic like the hash sample, and
/// raising the cap only adds entities.
fn select_new(mut new: Vec<&Iri>, max_new: Option<usize>) -> FxHashSet<Iri> {
    if let Some(cap) = max_new {
        if new.len() > cap {
            new.sort_by_cached_key(|e| (fnv1a(e), e.to_string()));
            new.truncate(cap);
        }
    }
    new.into_iter().cloned().collect()
}

fn named_class(ce: &ClassExpression<RcStr>) -> Option<&Iri> {
    match ce {
        ClassExpression::Class(Class(i)) => Some(i),
        _ => None,
    }
}

fn named_individual(i: &Individual<RcStr>) -> Option<&Iri> {
    match i {
        Individual::Named(NamedIndividual(i)) => Some(i),
        _ => None,
    }
}

/// Calls `f` with each class/individual the axiom is "about". An axiom is kept
/// when any of its owners is sampled; an axiom with no owner (ontology header,
/// property axioms, GCIs, annotations on properties) is always kept.
fn for_each_owner<'a>(c: &'a Component<RcStr>, mut f: impl FnMut(&'a Iri)) {
    match c {
        Component::DeclareClass(DeclareClass(Class(i)))
        | Component::DeclareNamedIndividual(DeclareNamedIndividual(NamedIndividual(i)))
        | Component::DisjointUnion(DisjointUnion(Class(i), _))
        | Component::AnnotationAssertion(AnnotationAssertion { subject: AnnotationSubject::IRI(i), .. }) => f(i),
        Component::SubClassOf(SubClassOf { sub: ce, .. }) | Component::HasKey(HasKey { ce, .. }) => {
            named_class(ce).into_iter().for_each(f)
        }
        Component::EquivalentClasses(EquivalentClasses(v))
        | Component::DisjointClasses(DisjointClasses(v)) => v.iter().filter_map(named_class).for_each(f),
        Component::ClassAssertion(ClassAssertion { i: from, .. })
        | Component::ObjectPropertyAssertion(ObjectPropertyAssertion { from, .. })
        | Component::NegativeObjectPropertyAssertion(NegativeObjectPropertyAssertion { from, .. })
        | Component::DataPropertyAssertion(DataPropertyAssertion { from, .. })
        | Component::NegativeDataPropertyAssertion(NegativeDataPropertyAssertion { from, .. }) => {
            named_individual(from).into_iter().for_each(f)
        }
        Component::SameIndividual(SameIndividual(v))
        | Component::DifferentIndividuals(DifferentIndividuals(v)) => {
            v.iter().filter_map(named_individual).for_each(f)
        }
        _ => {}
    }
}

/// Whether an axiom goes into the sample on its own account: it belongs to a
/// sampled entity, belongs to no class or individual, or annotates a property.
fn keep_axiom(
    c: &Component<RcStr>,
    all: &FxHashSet<Iri>,
    properties: &FxHashSet<Iri>,
    sampled: &FxHashSet<Iri>,
) -> bool {
    if let Component::AnnotationAssertion(AnnotationAssertion { subject: AnnotationSubject::IRI(i), .. }) = c {
        if properties.contains(i) {
            return true;
        }
    }
    let (mut owned, mut picked) = (false, false);
    for_each_owner(c, |o| {
        if all.contains(o) {
            owned = true;
            picked |= sampled.contains(o);
        }
    });
    !owned || picked
}

/// Collects the classes and named individuals an axiom mentions.
#[derive(Default)]
struct Signature(FxHashSet<Iri>);

impl Visit<RcStr> for Signature {
    fn visit_class(&mut self, c: &Class<RcStr>) {
        self.0.insert(c.0.clone());
    }
    fn visit_named_individual(&mut self, i: &NamedIndividual<RcStr>) {
        self.0.insert(i.0.clone());
    }
}

/// How a class gets a superclass: `SubClassOf(c, NamedClass)` (named), or any
/// other `SubClassOf(c, _)` / `EquivalentClasses(.., c, ..)`.
struct ParentAxiom<'a> {
    named: bool,
    ac: &'a AnnotatedComponent<RcStr>,
}

fn parent_axioms<'a>(ac: &'a AnnotatedComponent<RcStr>, mut f: impl FnMut(&'a Iri, ParentAxiom<'a>)) {
    match &ac.component {
        Component::SubClassOf(SubClassOf { sub: ClassExpression::Class(Class(i)), sup }) => {
            f(i, ParentAxiom { named: matches!(sup, ClassExpression::Class(_)), ac })
        }
        Component::EquivalentClasses(EquivalentClasses(v)) => {
            for i in v.iter().filter_map(named_class) {
                f(i, ParentAxiom { named: false, ac });
            }
        }
        _ => {}
    }
}

struct Args {
    input: String,
    output: String,
    rate: u64,
    state: Option<String>,
    /// Most new entities to include in full; None: no limit.
    max_new: Option<usize>,
    /// None: same as the input.
    format: Option<Format>,
}

fn sample(a: Args) -> Result<(), Error> {
    let Loaded { ont, format: input_format, prefixes } = read_ontology(&a.input)?;
    let format = a.format.unwrap_or(input_format);
    let Scan { version, all, properties } = scan(&ont);

    let (baseline_path, baseline_source) = match &a.state {
        Some(prefix) => choose_baseline(prefix, version.as_deref())?,
        None => (None, "none: no --state given".into()),
    };
    let baseline_version = baseline_path.as_deref().and_then(list_version).flatten();
    let baseline = baseline_path.as_deref().map(read_entities).transpose()?;

    // 1. Pick entities: the hash sample, plus what is new since the baseline
    //    (all of it, or up to --max-new of it).
    let new: Vec<&Iri> = match &baseline {
        Some(b) => all.iter().filter(|e| !b.contains(e.as_ref())).collect(),
        None => Vec::new(),
    };
    let new_count = new.len();
    let mut sampled = select_new(new, a.max_new);
    let new_included = sampled.len();
    sampled.extend(all.iter().filter(|e| in_hash_sample(e, a.rate)).cloned());
    drop(baseline);

    // 2. Keep every axiom owned by a sampled entity, and every unowned axiom.
    //    Index the parent axioms of unsampled classes on the way, for stubs.
    let mut out = ComponentMappedOntology::<RcStr, RcAnnotatedComponent>::new();
    let mut axioms_out = 0usize;
    let mut keep = |out: &mut ComponentMappedOntology<RcStr, RcAnnotatedComponent>,
                    ac: &AnnotatedComponent<RcStr>| {
        axioms_out += out.insert(ac.clone()) as usize;
    };
    let mut walk = Walk::new(Signature::default());
    let mut parents: FxHashMap<&Iri, Vec<ParentAxiom>> = FxHashMap::default();
    for ac in ont.iter() {
        if keep_axiom(&ac.component, &all, &properties, &sampled) {
            walk.annotated_component(ac);
            keep(&mut out, ac);
        }
        parent_axioms(ac, |i, p| {
            if !sampled.contains(i) {
                parents.entry(i).or_default().push(p);
            }
        });
    }

    // 3. Entities referenced by kept axioms but not sampled become "stubs": they
    //    get their declaration and annotations (else ROBOT reports e.g. missing
    //    labels) and a route to a superclass (else missing_superclass). The
    //    parents pulled in become stubs too, up to the roots.
    let mut stubs: FxHashSet<Iri> = FxHashSet::default();
    let mut queue: Vec<Iri> = walk.as_mut_visit().0.drain().collect();
    while let Some(s) = queue.pop() {
        if !all.contains(&s) || sampled.contains(&s) || !stubs.insert(s.clone()) {
            continue;
        }
        let Some(ps) = parents.get(&s) else { continue };
        let any_named = ps.iter().any(|p| p.named);
        for p in ps.iter().filter(|p| p.named == any_named) {
            keep(&mut out, p.ac);
            walk.annotated_component(p.ac);
            queue.extend(walk.as_mut_visit().0.drain());
        }
    }
    drop(parents);
    for ac in ont.iter() {
        let mut is_stub = false;
        if matches!(
            ac.component,
            Component::DeclareClass(_) | Component::DeclareNamedIndividual(_) | Component::AnnotationAssertion(_)
        ) {
            for_each_owner(&ac.component, |o| is_stub |= stubs.contains(o));
        }
        if is_stub {
            keep(&mut out, ac);
        }
    }

    // Free the input before serialising: peak memory is the input plus the
    // output otherwise.
    let axioms_in = ont.iter().len();
    if let Some(prefix) = &a.state {
        write_entities(&format!("{prefix}-entities.txt"), version.as_deref(), &all)?;
    }
    let (entities, sampled_count, stub_count) = (all.len(), sampled.len(), stubs.len());
    drop((ont, all, properties, sampled, stubs));
    write_ontology(&a.output, &out, format, prefixes.as_ref())?;

    println!(
        "{}",
        json_object(&[
            ("version", Json::Str(version.as_deref())),
            ("format", Json::Str(Some(format.name()))),
            ("rate_per_mille", Json::Num(Some(a.rate as usize))),
            ("entities", Json::Num(Some(entities))),
            ("sampled", Json::Num(Some(sampled_count))),
            ("new", Json::Num(Some(new_count))),
            ("new_included", Json::Num(Some(new_included))),
            ("max_new", Json::Num(a.max_new)),
            ("stubs", Json::Num(Some(stub_count))),
            ("baseline_used", Json::Bool(baseline_path.is_some())),
            ("baseline_source", Json::Str(Some(&baseline_source))),
            ("baseline_version", Json::Str(baseline_version.as_deref())),
            ("axioms_in", Json::Num(Some(axioms_in))),
            ("axioms_out", Json::Num(Some(axioms_out))),
        ])
    );
    Ok(())
}

/// A value in the one-line JSON summaries; `None` is written as null.
enum Json<'a> {
    Str(Option<&'a str>),
    Num(Option<usize>),
    Bool(bool),
}

/// A flat JSON object, keeping each name next to its value.
fn json_object(fields: &[(&str, Json)]) -> String {
    let fields: Vec<String> = fields
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Json::Str(None) | Json::Num(None) => "null".to_string(),
                Json::Str(Some(s)) => format!(
                    "\"{}\"",
                    s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
                ),
                Json::Num(Some(n)) => n.to_string(),
                Json::Bool(b) => b.to_string(),
            };
            format!("\"{name}\": {value}")
        })
        .collect();
    format!("{{{}}}", fields.join(", "))
}

fn entities_cmd(input: &str, output: &str) -> Result<(), Error> {
    let Scan { version, all, .. } = scan(&read_ontology(input)?.ont);
    write_entities(output, version.as_deref(), &all)?;
    println!(
        "{}",
        json_object(&[
            ("version", Json::Str(version.as_deref())),
            ("entities", Json::Num(Some(all.len()))),
        ])
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

const USAGE: &str = "usage:
  horned-sample sample   <input> <output> --rate <per_mille 1-1000>
                         [--format owl|ttl|nt|owx|ofn]   (default: same as input)
                         [--state <prefix>] [--max-new <n>]
  horned-sample entities <input> <entities.txt>";

fn parse_sample_args(rest: &[String]) -> Result<Args, Error> {
    let mut pos = Vec::new();
    let (mut rate, mut state, mut format, mut max_new) = (None, None, None, None);
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--rate" => rate = Some(value()?.parse::<u64>()?),
            "--state" => state = Some(value()?),
            "--format" => format = Some(Format::parse(&value()?)?),
            "--max-new" => max_new = Some(value()?.parse::<usize>()?),
            s if s.starts_with("--") => return Err(format!("unknown option {s}").into()),
            _ => pos.push(arg.clone()),
        }
    }
    let rate = rate.ok_or("--rate is required")?;
    if !(1..=1000).contains(&rate) {
        return Err("--rate must be between 1 and 1000 (per mille)".into());
    }
    let [input, output]: [String; 2] = pos
        .try_into()
        .map_err(|_| "expected <input> <output>")?;
    Ok(Args { input, output, rate, state, max_new, format })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let result = match args.get(1).map(String::as_str) {
        Some("sample") => parse_sample_args(&args[2..]).and_then(sample),
        Some("entities") if args.len() == 4 => entities_cmd(&args[2], &args[3]),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("horned-sample: error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable() {
        // Standard FNV-1a test vectors: changing the hash would reshuffle every sample.
        assert_eq!(fnv1a(""), 0xcbf29ce484222325);
        assert_eq!(fnv1a("a"), 0xaf63dc4c8601ec8c);
    }

    #[test]
    fn raising_rate_only_adds() {
        let iris: Vec<String> = (0..5000).map(|i| format!("http://x/C_{i}")).collect();
        for e in &iris {
            if in_hash_sample(e, 50) {
                assert!(in_hash_sample(e, 100));
            }
        }
        let n = iris.iter().filter(|e| in_hash_sample(e, 100)).count();
        assert!((400..600).contains(&n), "10% of 5000 should be ~500, got {n}");
    }

    #[test]
    fn new_entities_capped_deterministically() {
        let b = Build::new_rc();
        let iris: Vec<Iri> = (0..100).map(|i| b.iri(format!("http://x/C_{i}"))).collect();
        let refs = || iris.iter().collect::<Vec<_>>();
        assert_eq!(select_new(refs(), None).len(), 100);
        assert_eq!(select_new(refs(), Some(500)).len(), 100);
        let ten = select_new(refs(), Some(10));
        assert_eq!(ten.len(), 10);
        // Same picks whatever the input order, and a higher cap keeps them.
        let mut reversed = refs();
        reversed.reverse();
        assert_eq!(select_new(reversed, Some(10)), ten);
        assert!(ten.is_subset(&select_new(refs(), Some(20))));
    }

    #[test]
    fn baseline_rotation() {
        let dir = std::env::temp_dir().join(format!("horned-sample-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let prefix = dir.join("x").to_string_lossy().to_string();
        let empty = FxHashSet::default();
        let current = format!("{prefix}-entities.txt");
        // First run: nothing to compare with.
        assert_eq!(choose_baseline(&prefix, Some("v1")).unwrap().0, None);
        write_entities(&current, Some("v1"), &empty).unwrap();
        // Same release again: still nothing.
        assert_eq!(choose_baseline(&prefix, Some("v1")).unwrap().0, None);
        // New release: last run's list becomes the baseline, and stays so on reruns.
        let (b, source) = choose_baseline(&prefix, Some("v2")).unwrap();
        assert!(b.is_some() && source == "release v1");
        write_entities(&current, Some("v2"), &empty).unwrap();
        assert!(choose_baseline(&prefix, Some("v2")).unwrap().0.is_some());
        // No version IRI: no baseline.
        assert_eq!(choose_baseline(&prefix, None).unwrap().0, None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn punned_property_annotations_kept() {
        // http://x/p is both a class (not sampled) and an object property.
        let b = Build::new_rc();
        let p = b.iri("http://x/p");
        let all: FxHashSet<Iri> = [p.clone()].into_iter().collect();
        let properties = all.clone();
        let none = FxHashSet::default();
        let label = Component::from(AnnotationAssertion {
            subject: AnnotationSubject::IRI(p.clone()),
            ann: Annotation {
                ap: b.annotation_property("http://www.w3.org/2000/01/rdf-schema#label"),
                av: AnnotationValue::Literal(Literal::Simple { literal: "p".into() }),
                ann: Default::default(),
            },
        });
        assert!(keep_axiom(&label, &all, &properties, &none));
        // Its class axioms still follow the class's sampling.
        let sub = Component::from(SubClassOf {
            sub: ClassExpression::Class(b.class("http://x/p")),
            sup: ClassExpression::Class(b.class("http://x/q")),
        });
        assert!(!keep_axiom(&sub, &all, &properties, &none));
        assert!(keep_axiom(&sub, &all, &properties, &all));
    }

    #[test]
    fn entity_list_write_leaves_no_temporary() {
        let dir = std::env::temp_dir().join(format!("horned-sample-write-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x-entities.txt").to_string_lossy().to_string();
        let b = Build::new_rc();
        let ents: FxHashSet<Iri> = [b.iri("http://x/A")].into_iter().collect();
        write_entities(&path, Some("v1"), &ents).unwrap();
        assert_eq!(list_version(&path), Some(Some("v1".into())));
        assert!(read_entities(&path).unwrap().contains("http://x/A"));
        assert!(!std::path::Path::new(&format!("{path}.tmp")).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn json_summary() {
        let s = json_object(&[
            ("v", Json::Str(Some("a \"b\" \\ c"))),
            ("n", Json::Num(None)),
            ("ok", Json::Bool(true)),
        ]);
        assert_eq!(s, r#"{"v": "a \"b\" \\ c", "n": null, "ok": true}"#);
    }

    #[test]
    fn format_names() {
        assert_eq!(Format::parse("rdf").unwrap(), Format::RdfXml);
        assert_eq!(Format::parse("ttl").unwrap().name(), "Turtle");
        assert!(Format::parse("obo").is_err());
    }
}
