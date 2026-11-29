//! A grid's rows alone, for a fix loop: `HOLON_GRID_ONLY="key=value;key=value"` keeps the rows
//! whose fields have those values, each matched exactly. A run with it set is a partial round:
//! it says so at its start and its end, checks each row it runs as the whole grid does, and skips
//! what needs the whole grid (a debt still owed somewhere, a known fault still seen, the grid's
//! size, every kind of finding still shown). It never stands for a complete round: the check
//! script unsets it (docs/engineering/themes/testing.md, "Working on a grid").
//!
//! **Marks:** docs/engineering/themes/testing.md#Some rows alone: HOLON_GRID_ONLY
//!
//! Each failing row ends with the value that reruns it alone (`Only::rerun`).

/// The variable that keeps some rows of a grid.
pub(super) const VAR: &str = "HOLON_GRID_ONLY";

/// The rows a run keeps: none set is every row.
pub(super) struct Only {
    grid: &'static str,
    pairs: Vec<(String, String)>,
}

impl Only {
    /// `HOLON_GRID_ONLY` for the grid named `grid`, whose rows have the fields `keys`. A key the
    /// grid's rows don't have fails at once, naming the ones they do.
    pub(super) fn from_env(grid: &'static str, keys: &[&str]) -> Only {
        let pairs = match std::env::var(VAR) {
            Ok(v) => parse(&v),
            Err(_) => Vec::new(),
        };
        for (k, _) in &pairs {
            assert!(keys.contains(&k.as_str()), "{VAR}: the {grid} grid's rows have no \"{k}\": its keys are {}", keys.join(", "));
        }
        // CI's rounds are complete ones: a partial round there would pass for one.
        assert!(pairs.is_empty() || std::env::var_os("CI").is_none(), "{VAR} is set under CI: a partial round can't stand for a complete one");
        let only = Only { grid, pairs };
        if only.partial() {
            only.banner("begins");
        }
        only
    }

    /// Whether only some rows run: what needs the whole grid is skipped.
    pub(super) fn partial(&self) -> bool {
        !self.pairs.is_empty()
    }

    /// Whether the row whose fields are `fields` runs.
    pub(super) fn keeps(&self, fields: &[(&str, &str)]) -> bool {
        self.pairs.iter().all(|(k, v)| fields.iter().any(|(fk, fv)| fk == k && fv == v))
    }

    /// The rows of `all` kept, by their fields; a filter that keeps none fails, as a typo would.
    pub(super) fn filter<T>(&self, all: Vec<T>, fields: impl Fn(&T) -> Vec<(&'static str, String)>) -> Vec<T> {
        if !self.partial() {
            return all;
        }
        let total = all.len();
        let kept: Vec<T> = all
            .into_iter()
            .filter(|t| {
                let f = fields(t);
                self.keeps(&f.iter().map(|(k, v)| (*k, v.as_str())).collect::<Vec<_>>())
            })
            .collect();
        assert!(!kept.is_empty(), "{VAR}={:?}: none of the {} grid's {total} rows has these values", self.value(), self.grid);
        println!("{VAR}: {} of the {} grid's {total} rows", kept.len(), self.grid);
        kept
    }

    /// The setting as given back: `key=value;key=value`.
    fn value(&self) -> String {
        self.pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(";")
    }

    /// Said loudly: this run is not a complete round.
    pub(super) fn banner(&self, when: &str) {
        if self.partial() {
            println!("\n######## PARTIAL ROUND {when}: {VAR}='{}' ran only some of the {} grid's rows; what needs the whole grid (debts still owed, known faults still seen, its size, every kind still shown) was NOT checked. Not a complete round. ########\n", self.value(), self.grid);
        }
    }

    /// The value that reruns the row whose fields are `fields` alone, written for a shell.
    pub(super) fn rerun(fields: &[(&str, &str)]) -> String {
        let value = fields.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(";");
        format!(" [rerun alone: {VAR}='{}']", value.replace('\'', "'\\''"))
    }
}

impl Drop for Only {
    fn drop(&mut self) {
        self.banner("ends");
    }
}

/// `key=value;key=value`, each value up to the next `;` (a value holds no `;`: the grids' fields
/// don't), the key up to the first `=` (a value may hold `=`, as `===`).
fn parse(v: &str) -> Vec<(String, String)> {
    v.split(';')
        .filter(|p| !p.trim().is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or_else(|| panic!("{VAR}: \"{p}\" is no key=value"));
            (k.trim().to_string(), v.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Guards:** `HOLON_GRID_ONLY`'s reading: a value holding `=` (`===`) is kept whole, a row is
    /// kept only where every pair matches, and the rerun value of a row reads back as a filter
    /// that keeps that row.
    #[test]
    fn a_grid_filter_reads_its_pairs_and_keeps_a_row_by_all_of_them() {
        let pairs = parse("shape=before a return;mark=w;condition=notes[req.json.k] === \"v\"");
        assert_eq!(pairs[2], ("condition".to_string(), "notes[req.json.k] === \"v\"".to_string()));
        let only = Only { grid: "test", pairs };
        let row = [("shape", "before a return"), ("mark", "w"), ("condition", "notes[req.json.k] === \"v\"")];
        assert!(only.keeps(&row));
        assert!(!only.keeps(&[("shape", "before a return"), ("mark", "p"), ("condition", "notes[req.json.k] === \"v\"")]));
        let again = Only::rerun(&row);
        let value = again.split_once("='").unwrap().1.strip_suffix("']").unwrap();
        assert!(Only { grid: "test", pairs: parse(value) }.keeps(&row));
    }
}
