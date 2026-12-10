//! Every BDD feature file has to be run by the CI.
//!
//! The CI splits the features over four jobs by the prefix of the file name
//! (`filter:` of the `test-bdd` matrix in `.github/workflows/ci.yml`). A feature
//! file whose name starts with none of these prefixes is never run there, and
//! nothing else points that out.

use std::path::Path;

#[test]
fn every_feature_file_is_covered_by_the_ci_filters() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workflow = std::fs::read_to_string(root.join(".github/workflows/ci.yml"))
        .expect("the CI workflow is part of the repository");

    let filters: Vec<String> = workflow
        .lines()
        .filter_map(|line| line.trim().strip_prefix("filter:"))
        .flat_map(|list| list.split(','))
        .map(|prefix| prefix.trim().to_string())
        .filter(|prefix| !prefix.is_empty())
        .collect();
    assert!(
        !filters.is_empty(),
        "no `filter:` entries found in the CI workflow"
    );

    let features = root.join("tests/bdd/features");
    let mut uncovered = Vec::new();
    for entry in std::fs::read_dir(&features).expect("features directory") {
        let path = entry.expect("directory entry").path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.ends_with(".feature")
            && !filters
                .iter()
                .any(|prefix| name.starts_with(prefix.as_str()))
        {
            uncovered.push(name.to_string());
        }
    }
    uncovered.sort();

    assert!(
        uncovered.is_empty(),
        "no job of the CI runs these feature files: add a prefix for each of them \
         to a `filter` of .github/workflows/ci.yml: {uncovered:?}"
    );
}
