//! Disposable, scope-local lexical and path index. Hits are locators: the
//! caller must resolve their exact revision through current source admission.
use rusqlite::{Connection, Result, params};
use std::collections::{BTreeMap, BTreeSet};

pub struct IndexedTopic<'a> {
    pub key: &'a str,
    pub revision: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub paths: &'a [String],
    pub importance: u64,
    pub trusted: bool,
    pub permanent: bool,
    pub last_used_ms: i64,
    pub uses: u64,
    pub project: bool,
}

pub struct RankedTopic {
    pub key: String,
    pub revision: String,
    pub score: f64,
}

fn cjk(c: char) -> bool {
    matches!(c as u32,0x3400..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af | 0x3040..=0x30ff | 0xac00..=0xd7af)
}

fn tokens(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = None;
    let mut word = String::new();
    for c in input.chars().chain([' ']) {
        if !cjk(c) && c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        } else if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        if cjk(c) {
            if let Some(p) = last {
                out.push(format!("{p}{c}"));
            }
            out.push(c.to_string());
            last = Some(c);
        } else {
            last = None;
        }
    }
    out
}

pub struct TopicIndex(Connection);

impl TopicIndex {
    pub fn open(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "trusted_schema", false)?;
        match conn.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))? {
            0 => conn.execute_batch("BEGIN IMMEDIATE;
                CREATE TABLE IF NOT EXISTS topics(key TEXT PRIMARY KEY,revision TEXT NOT NULL,importance INTEGER,trusted INTEGER,permanent INTEGER,last_used_ms INTEGER,uses INTEGER,project INTEGER);
                CREATE VIRTUAL TABLE IF NOT EXISTS lexical USING fts5(title,paths,body, tokenize='unicode61');
                CREATE TABLE IF NOT EXISTS affinity(path TEXT NOT NULL,topic INTEGER NOT NULL, PRIMARY KEY(path,topic));
                CREATE TABLE IF NOT EXISTS source_manifest(singleton INTEGER PRIMARY KEY CHECK(singleton=1), payload BLOB NOT NULL, mac BLOB NOT NULL);
                PRAGMA user_version=1;
                COMMIT;")?,
            1 => (),
            _ => return Err(rusqlite::Error::InvalidQuery),
        }
        Ok(Self(conn))
    }

    pub fn reset_schema(&mut self) -> Result<()> {
        self.0.execute_batch(
            "DROP TABLE lexical; DROP TABLE affinity; DROP TABLE topics;
             DROP TABLE source_manifest; PRAGMA user_version=0;",
        )
    }

    #[cfg(windows)]
    pub(crate) fn source_manifest(&self) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        use rusqlite::OptionalExtension;
        self.0
            .query_row(
                "SELECT payload,mac FROM source_manifest WHERE singleton=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
    }

    #[cfg(windows)]
    pub(crate) fn save_source_manifest(&self, payload: &[u8], mac: &[u8]) -> Result<()> {
        self.0.execute(
            "INSERT OR REPLACE INTO source_manifest (singleton,payload,mac) VALUES (1,?1,?2)",
            params![payload, mac],
        )?;
        Ok(())
    }

    pub fn versions(&self) -> Result<BTreeMap<String, String>> {
        self.0
            .prepare("SELECT key,revision FROM topics")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    pub fn sync(&mut self, removed: &[String], documents: &[IndexedTopic<'_>]) -> Result<()> {
        let tx = self.0.transaction()?;
        for key in removed
            .iter()
            .map(String::as_str)
            .chain(documents.iter().map(|d| d.key))
        {
            tx.execute(
                "DELETE FROM lexical WHERE rowid=(SELECT rowid FROM topics WHERE key=?1)",
                [key],
            )?;
            tx.execute(
                "DELETE FROM affinity WHERE topic=(SELECT rowid FROM topics WHERE key=?1)",
                [key],
            )?;
            tx.execute("DELETE FROM topics WHERE key=?1", [key])?;
        }
        for d in documents {
            tx.execute(
                "INSERT INTO topics VALUES(?,?,?,?,?,?,?,?)",
                params![
                    d.key,
                    d.revision,
                    d.importance.clamp(1, 5),
                    d.trusted,
                    d.permanent,
                    d.last_used_ms,
                    d.uses.min(i64::MAX as u64),
                    d.project
                ],
            )?;
            let rowid = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO lexical(rowid,title,paths,body) VALUES(?,?,?,?)",
                params![
                    rowid,
                    tokens(d.title).join(" "),
                    tokens(&d.paths.join(" ")).join(" "),
                    tokens(d.body).join(" ")
                ],
            )?;
            for path in d.paths {
                tx.execute(
                    "INSERT OR IGNORE INTO affinity VALUES(?,?)",
                    params![path, rowid],
                )?;
            }
        }
        tx.commit()
    }

    pub fn search(&self, query: &str, cwd: &str, now: i64) -> Result<Vec<RankedTopic>> {
        self.search_with_usage(query, cwd, now, |_, _| (0, None))
    }
    pub fn search_with_usage(
        &self,
        query: &str,
        cwd: &str,
        now: i64,
        usage: impl Fn(&str, &str) -> (u64, Option<i64>),
    ) -> Result<Vec<RankedTopic>> {
        let terms: BTreeSet<_> = tokens(query).into_iter().take(256).collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let expression = terms
            .into_iter()
            .map(|w| format!("\"{w}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        let mut ranks = BTreeMap::<i64, f64>::new();
        let mut stmt = self.0.prepare(
            "SELECT lexical.rowid FROM lexical JOIN topics ON topics.rowid=lexical.rowid WHERE
                 lexical MATCH ? ORDER BY bm25(lexical,4,3,1),topics.key",
        )?;
        for (i, row) in stmt
            .query_map([expression], |r| r.get::<_, i64>(0))?
            .enumerate()
        {
            ranks.insert(row?, 1.0 / (61 + i) as f64);
        }
        let mentioned: Vec<&str> = query
            .split(|c: char| !(c.is_alphanumeric() || "/._-#".contains(c)))
            .filter(|s| !s.is_empty())
            .collect();
        let mut affinity = BTreeMap::<(String, i64), usize>::new();
        for row in self
            .0
            .prepare(
                "SELECT affinity.path, topics.key, affinity.topic FROM affinity JOIN topics ON
                 topics.rowid=affinity.topic",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?
        {
            let (path, key, id) = row?;
            let base = path.trim_end_matches("/**").trim_end_matches('/');
            if !base.is_empty()
                && (mentioned.iter().any(|p| {
                    *p == base || p.strip_prefix(base).is_some_and(|s| s.starts_with('/'))
                }) || cwd.ends_with(&format!("/{base}"))
                    || cwd.contains(&format!("/{base}/")))
            {
                *affinity.entry((key, id)).or_default() += 1;
            }
        }
        let mut affinities: Vec<_> = affinity.into_iter().collect();
        affinities.sort_by(|(a, an), (b, bn)| bn.cmp(an).then_with(|| a.cmp(b)));
        for (i, ((_, id), _)) in affinities.into_iter().enumerate() {
            *ranks.entry(id).or_default() += 1.0 / (61 + i) as f64;
        }
        let mut stmt = self.0.prepare(
            "SELECT key,revision,importance,trusted,permanent,last_used_ms,uses,project FROM
                 topics WHERE rowid=?",
        )?;
        let mut hits = Vec::new();
        for (id, rrf) in ranks {
            hits.push(stmt.query_row([id], |r| {
                let key: String = r.get(0)?;
                let revision: String = r.get(1)?;
                let (recorded, last) = usage(&key, &revision);
                let age_days =
                    now.saturating_sub(last.unwrap_or(r.get(5)?)).max(0) as f64 / 86_400_000.0;
                let uses = r.get::<_, u64>(6)?.saturating_add(recorded) as f64;
                let freshness = if r.get::<_, bool>(4)? {
                    1.0
                } else {
                    0.5 + 0.5 * 2f64.powf(-age_days / (90.0 * (1.0 + uses.ln_1p())))
                };
                let score = rrf
                    * freshness
                    * (0.85 + 0.05 * r.get::<_, f64>(2)?)
                    * (if r.get::<_, bool>(3)? { 1.15 } else { 1.0 })
                    * (if r.get::<_, bool>(7)? { 1.12 } else { 1.0 });
                Ok(RankedTopic {
                    key,
                    revision,
                    score,
                })
            })?);
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.key.cmp(&b.key)));
        Ok(hits)
    }
}
