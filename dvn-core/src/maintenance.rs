use crate::{Reclaimed, Repo, Result, format::*, model::load_tree};
use std::{collections::BTreeSet, fs, path::PathBuf};
fn generated_name(s: &str) -> bool {
    let mut pieces = s.split('-');
    (0..3).all(|_| {
        pieces
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    }) && pieces.next().is_none()
}
fn packed(s: &str) -> bool {
    s.strip_suffix(".pack")
        .or_else(|| s.strip_suffix(".idx"))
        .is_some_and(|v| parse(v).is_ok())
}
impl Repo {
    pub fn gc(&mut self, dry: bool) -> Result<Reclaimed> {
        if !dry {
            self.mutation()?;
            // What the reflog has held long enough is let go first, as in Git.
            self.reflog_expire(crate::Expire::Usual)?;
        }
        let source = self.store()?;
        let (_, live) = self.verify_store(&source)?;
        let plan = source.plan(&live.direct)?;
        let groups = plan.groups;
        let reduction = self.state.packs.len() - groups.len();
        let (mut garbage, mut empty_dirs, stale_bytes) = self.garbage()?;
        let stale_count = garbage.len();
        // Per removed segment: pack header/footer, framed index/count/digest, state ID.
        let savings =
            plan.dead_bytes + reduction as u64 * (56 + 56 + 32 + if self.compact { 32 } else { 0 });
        if !dry {
            let tmp = self.db.join("tmp");
            let catalogue = if savings > 0 {
                source.consolidate(&groups, &live, &tmp)?
            } else {
                self.state.packs.clone()
            };
            if savings > 0 || catalogue != self.state.packs {
                let load = |catalogue: &[Id]| -> Result<crate::pack::Store> {
                    let packs = self.db.join("packs");
                    let store =
                        crate::pack::Store::load(&packs, catalogue, self.profile, self.compact)?;
                    Ok(store.with_dense(self.dense).limited(self.limits))
                };
                let candidate = load(&catalogue)?;
                self.verify_store(&candidate)?;
                stop("gc-sealed");
                let mut state = self.state.clone();
                state.packs = catalogue;
                let key = self.stage_state(&mut state)?;
                self.switch(key, state)?;
                // Failed earlier compactions may have left the very pack just adopted.
                // Derive the sweep list again from the published catalogue.
                (garbage, empty_dirs, _) = self.garbage()?;
            }
            drop(source);
            for p in garbage {
                fs::remove_file(&p)?;
                stop("gc-sweep");
            }
            for dir in empty_dirs {
                fs::remove_dir(dir)?
            }
            for d in [
                "states",
                "commits",
                "manifests",
                "packs",
                "tmp",
                "transactions",
                "",
            ] {
                sync_dir(&self.db.join(d))?;
            }
        }
        Ok(Reclaimed {
            dry,
            files: stale_count as u64,
            bytes: stale_bytes,
            packed_bytes: savings,
            packs: if savings > 0 { reduction as u64 } else { 0 },
            held: self.only_logged()?,
        })
    }
    fn garbage(&self) -> Result<(Vec<PathBuf>, Vec<PathBuf>, u64)> {
        let mut live = BTreeSet::new();
        live.insert(self.db.join("states").join(hex(&self.state_id)));
        for i in &self.state.packs {
            for ext in ["pack", "idx"] {
                live.insert(self.db.join("packs").join(format!("{}.{ext}", hex(i))));
            }
        }
        // After the commits, what the index holds and no commit has yet.
        let rounds = self.kept(true)?.into_iter().map(Some).chain([None]);
        for round in rounds {
            let dir = self.db.join("manifests");
            let all: Vec<Id> = match round {
                Some(i) => {
                    let c = self.commit_obj(i)?;
                    live.insert(self.db.join("commits").join(hex(&i)));
                    live.insert(self.db.join("manifests").join(hex(&c.tree)));
                    load_tree(&dir, c.tree)?.into_values().collect()
                }
                None => self.state.staged.values().copied().collect(),
            };
            // Of what was forgotten, the record with its size stays and its pages go.
            let files: Vec<_> = all
                .into_iter()
                .filter(|f| live.insert(dir.join(hex(f))) && !self.forgotten.contains(f))
                .collect();
            for group in files.chunks(crate::pages::AHEAD) {
                let loaded = crate::pages::ahead(&dir, self.profile, group, self.limits.ahead());
                for &f in group {
                    crate::pages::visit(
                        &dir,
                        self.profile,
                        f,
                        Some(&loaded),
                        |p| {
                            live.insert(dir.join(hex(&p)));
                        },
                        |_, _| Ok(()),
                    )?;
                }
            }
        }
        let mut garbage: Vec<PathBuf> = Vec::new();
        let mut empty_dirs = Vec::new();
        let mut bytes = 0u64;
        for dir in [
            "states",
            "commits",
            "manifests",
            "packs",
            "tmp",
            "transactions",
            "",
        ] {
            for item in fs::read_dir(self.db.join(dir))? {
                let item = item?;
                let path = item.path();
                let filename = item.file_name();
                let s = filename.to_string_lossy();
                let checkout =
                    dir == "transactions" && s.strip_prefix("txn-").is_some_and(generated_name);
                let repair = dir == "tmp" && s.strip_prefix("repair-").is_some_and(generated_name);
                if (checkout || repair)
                    && item.file_type()?.is_dir()
                    && !crate::paths::link(&item.metadata()?)
                {
                    // A backup, link or unrecognised entry pins the entire
                    // directory for manual recovery.
                    let mut staged = Vec::new();
                    let mut recognised = true;
                    for file in fs::read_dir(&path)? {
                        let file = file?;
                        let name = file.file_name();
                        let name = name.to_string_lossy();
                        let known = if repair {
                            packed(&name) || name.strip_prefix("tmp-").is_some_and(generated_name)
                        } else {
                            name == crate::checkout::FOLDER
                                || name.strip_prefix("new-").is_some_and(|n| {
                                    !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
                                })
                        };
                        if !known
                            || !file.file_type()?.is_file()
                            || crate::paths::link(&file.metadata()?)
                        {
                            recognised = false;
                            break;
                        }
                        staged.push((file.path(), file.metadata()?.len()));
                    }
                    if recognised {
                        for (p, n) in staged {
                            garbage.push(p);
                            bytes += n;
                        }
                        empty_dirs.push(path);
                    }
                    continue;
                }
                let owned = s.strip_prefix("tmp-").is_some_and(generated_name)
                    || match dir {
                        "packs" => packed(&s),
                        // Also the packs that a fetch over HTTPS gathers there.
                        "tmp" => generated_name(&s) || packed(&s),
                        "" | "transactions" => false,
                        _ => parse(&s).is_ok(),
                    };
                if owned && item.file_type()?.is_file() && !live.contains(&path) {
                    bytes += item.metadata()?.len();
                    garbage.push(path)
                }
            }
        }
        Ok((garbage, empty_dirs, bytes))
    }
}
