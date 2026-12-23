# horned-sample

Some OBO ontologies are too large for ROBOT to check whole. For those, the
dashboard runs ROBOT on a sample written by this tool, which uses
[horned-owl](https://docs.rs/horned-owl) to parse the ontology.

The ontologies to sample are listed in `dashboard-config.yml`. This is the
only list of "big" ontologies in the dashboard:

```yaml
sampling:
  ontologies: [chebi, pr, ncbitaxon]
  rate_per_mille: 100            # optional, default 100: keep ~10% of classes and individuals
  max_new: 10000                 # optional, default 10000: most new classes included in full
```

An ontology that isn't listed, or a list with no ontology that's being run,
changes nothing.

A sampled ontology's page says so, and its `dashboard.yml` has a `sampled`
entry. The metrics and report counts on that page describe the sample, not
the whole ontology. If sampling a listed ontology fails, ROBOT gets the full
file, and `dashboard.py` checks it in "big mode", which does not load it into
memory. The failure is recorded as `sampled: {failed: true, ...}`, so the
ontology is sampled again only for a new release or new sampling settings.

## What goes into the sample

1. **Which entities:** a class or named individual is picked when the
   [FNV-1a](https://en.wikipedia.org/wiki/Fowler%E2%80%93Noll%E2%80%93Vo_hash_function)
   hash of its IRI, mod 1000, is below `rate_per_mille`. The same entities are
   picked on every run and machine. Raising the rate only adds entities; it
   never swaps out ones already picked.
2. **New entities:** every class or individual that is new since the
   previous release is picked as well (see below), up to `max_new`
   (default 10,000). If a release adds more than that, the `max_new` with the
   lowest IRI hashes are picked. The pick is stable between runs, and raising
   the cap only adds to it. The new entities left out still have the normal
   `rate_per_mille` chance.
3. **Axioms of picked entities:** declaration, annotations, `SubClassOf`,
   equivalent and disjoint classes, and assertions about them.
4. **Always kept:** the ontology header, all property axioms, and any axiom
   that is not about one class or individual (e.g. general class axioms).
5. **Stubs:** a class that a kept axiom mentions but that was not picked gets
   its declaration, annotations and a superclass, followed up to the roots.
   Without them ROBOT would report false `missing_label` and
   `missing_superclass` errors.

Tested on AGRO and CMO: for every report check, every problem ROBOT found in
the sample is also found in the whole ontology. Annotation-level problems on
stubs count toward the totals, so upper-level classes are over-represented.

## How "new" is decided

The dashboard keeps two lists in `build/ontologies/`:

| File | Contents |
|---|---|
| `{id}-entities.txt` | Entities of the release sampled last, with its version IRI on line 2 |
| `{id}-entities-baseline.txt` | Entities of the release before that |

On each run the sampler compares the version IRI it parsed with the one
recorded in those lists:

- **Same version IRI as last run:** compare with the same baseline again.
- **New version IRI:** last run's list becomes the baseline.
- **No saved lists (e.g. a fresh CI runner):** `horned_sample_ontology` in
  `util/lib.py` first downloads the previous release (its `.gz` when there is
  one) and lists its entities. For a new release, that is the version IRI
  recorded in `dashboard/{id}/dashboard.yml`. For a release sampled before,
  it is the `baseline_version` recorded in the `sampled` entry there, so every
  run of a release compares with the same baseline.
- **No version IRI, or the previous release can't be downloaded:** hash
  sample only.

## Command line

```sh
make build/horned-sample          # needs cargo

build/horned-sample sample chebi-raw.owl chebi-sample.owl --rate 100 --max-new 10000 \
    --state build/ontologies/chebi
build/horned-sample entities chebi-old.owl build/ontologies/chebi-entities-baseline.txt
```

The Docker image installs the binary as `/usr/local/bin/horned-sample`. When
`horned-sample` is on `PATH`, the dashboard uses it and doesn't build one, so
the image needs no cargo, and `make clean` doesn't remove it.

It reads RDF/XML, Turtle, N-Triples, OWL/XML and functional syntax. The
sample is written in the same format as the input. This matters because the
FP2 check (common format) reports the syntax ROBOT sees: an RDF/XML ontology
must stay RDF/XML to pass. To force a format, pass `--format owl|ttl|nt|owx|ofn`
(`owl` is RDF/XML). `sample` prints a JSON summary on stdout, including the
format it wrote.
