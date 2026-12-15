//! The changed-files tree. Directories that hold a single directory are
//! joined into one row (`src/main/java`) to keep deep paths short.

use std::collections::BTreeMap;

use crate::git::ChangedFile;

#[derive(Debug)]
pub struct Node {
    pub name: String,
    pub depth: usize,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// Index into the file list for leaves.
    pub file: Option<usize>,
    pub expanded: bool,
}

#[derive(Debug, Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
    roots: Vec<usize>,
    /// Visible nodes, top to bottom.
    pub rows: Vec<usize>,
    /// File indices in display order (for next / previous file).
    pub order: Vec<usize>,
}

#[derive(Default)]
struct Dir {
    dirs: BTreeMap<String, Dir>,
    files: Vec<(String, usize)>,
}

fn sort_key(s: &str) -> (String, String) {
    (s.to_lowercase(), s.to_string())
}

impl Tree {
    pub fn build(files: &[ChangedFile]) -> Tree {
        let mut root = Dir::default();
        for (i, f) in files.iter().enumerate() {
            let mut parts: Vec<&str> = f.path.split('/').collect();
            let name = parts.pop().unwrap_or_default().to_string();
            let mut dir = &mut root;
            for p in parts {
                dir = dir.dirs.entry(p.to_string()).or_default();
            }
            dir.files.push((name, i));
        }
        let mut t = Tree::default();
        let roots = t.add_dir(&root, None, 0);
        t.roots = roots;
        let mut order = Vec::new();
        for &r in &t.roots.clone() {
            t.collect_files(r, &mut order);
        }
        t.order = order;
        t.refresh();
        t
    }

    fn add_dir(&mut self, dir: &Dir, parent: Option<usize>, depth: usize) -> Vec<usize> {
        let mut ids = Vec::new();
        let mut dirs: Vec<(&String, &Dir)> = dir.dirs.iter().collect();
        dirs.sort_by_key(|(n, _)| sort_key(n));
        for (name, sub) in dirs {
            // Join chains of single directories.
            let mut name = name.clone();
            let mut sub = sub;
            while sub.files.is_empty() && sub.dirs.len() == 1 {
                let (n, s) = sub.dirs.iter().next().unwrap();
                name = format!("{name}/{n}");
                sub = s;
            }
            let id = self.nodes.len();
            self.nodes.push(Node {
                name,
                depth,
                parent,
                children: Vec::new(),
                file: None,
                expanded: true,
            });
            let children = self.add_dir(sub, Some(id), depth + 1);
            self.nodes[id].children = children;
            ids.push(id);
        }
        let mut files: Vec<&(String, usize)> = dir.files.iter().collect();
        files.sort_by_key(|(n, _)| sort_key(n));
        for (name, idx) in files {
            let id = self.nodes.len();
            self.nodes.push(Node {
                name: name.clone(),
                depth,
                parent,
                children: Vec::new(),
                file: Some(*idx),
                expanded: false,
            });
            ids.push(id);
        }
        ids
    }

    fn collect_files(&self, id: usize, out: &mut Vec<usize>) {
        let n = &self.nodes[id];
        if let Some(f) = n.file {
            out.push(f);
        }
        for &c in &n.children {
            self.collect_files(c, out);
        }
    }

    pub fn refresh(&mut self) {
        fn walk(t: &Tree, id: usize, rows: &mut Vec<usize>) {
            rows.push(id);
            let n = &t.nodes[id];
            if n.expanded {
                for &c in &n.children {
                    walk(t, c, rows);
                }
            }
        }
        let mut rows = Vec::new();
        for &r in &self.roots {
            walk(self, r, &mut rows);
        }
        self.rows = rows;
    }

    /// The visible row of a file, expanding its directories if needed.
    pub fn reveal(&mut self, file: usize) -> Option<usize> {
        let id = self.nodes.iter().position(|n| n.file == Some(file))?;
        let mut p = self.nodes[id].parent;
        let mut changed = false;
        while let Some(pid) = p {
            if !self.nodes[pid].expanded {
                self.nodes[pid].expanded = true;
                changed = true;
            }
            p = self.nodes[pid].parent;
        }
        if changed {
            self.refresh();
        }
        self.rows.iter().position(|&r| r == id)
    }

    pub fn is_dir(&self, row: usize) -> bool {
        self.rows
            .get(row)
            .is_some_and(|&id| self.nodes[id].file.is_none())
    }

    pub fn set_expanded(&mut self, row: usize, expanded: bool) {
        if let Some(&id) = self.rows.get(row)
            && self.nodes[id].file.is_none()
            && self.nodes[id].expanded != expanded
        {
            self.nodes[id].expanded = expanded;
            self.refresh();
        }
    }

    pub fn parent_row(&self, row: usize) -> Option<usize> {
        let id = *self.rows.get(row)?;
        let parent = self.nodes[id].parent?;
        self.rows.iter().position(|&r| r == parent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::FileStatus;

    fn f(p: &str) -> ChangedFile {
        ChangedFile {
            path: p.into(),
            old_path: p.into(),
            status: FileStatus::Modified,
        }
    }

    #[test]
    fn joins_single_directories() {
        let files = vec![
            f("src/main/java/app/A.java"),
            f("src/main/java/app/web/B.java"),
            f("build.gradle"),
        ];
        let t = Tree::build(&files);
        let names: Vec<_> = t
            .rows
            .iter()
            .map(|&r| (t.nodes[r].depth, t.nodes[r].name.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![
                (0, "src/main/java/app"),
                (1, "web"),
                (2, "B.java"),
                (1, "A.java"),
                (0, "build.gradle")
            ]
        );
        assert_eq!(t.order, vec![1, 0, 2]);
    }
}
