use std::collections::BTreeMap;

use garcon_contract::workflows::{WorkflowByteRange, WorkflowSourceRef};

use crate::Bundle;

#[derive(Default)]
pub(super) struct SourceIndex {
    files: BTreeMap<String, FileIndex>,
}

struct FileIndex {
    starts: Vec<usize>,
    rows: BTreeMap<usize, Row>,
}

struct Row {
    start: usize,
    end: usize,
    columns: Option<Vec<usize>>,
}

impl Row {
    fn new(text: &str, start: usize) -> Self {
        let text = text.trim_end_matches(['\r', '\n']);
        let columns = (!text.is_ascii()).then(|| {
            text.char_indices()
                .map(|(offset, _)| start + offset)
                .chain(std::iter::once(start + text.len()))
                .collect()
        });
        Self {
            start,
            end: start + text.len(),
            columns,
        }
    }

    fn range(&self, column: u32) -> Option<WorkflowByteRange> {
        let column = column.checked_sub(1)? as usize;
        let start = match &self.columns {
            Some(columns) => *columns.get(column)?,
            None if column <= self.end - self.start => self.start + column,
            None => return None,
        };
        Some(WorkflowByteRange {
            start: u32::try_from(start).ok()?,
            end: u32::try_from(self.end).ok()?,
        })
    }
}

impl FileIndex {
    fn new(text: &str) -> Self {
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(offset, _)| offset + 1))
            .take_while(|start| *start < text.len())
            .collect();
        Self {
            starts,
            rows: BTreeMap::new(),
        }
    }

    fn range(&mut self, text: &str, line: u32, column: u32) -> Option<WorkflowByteRange> {
        let index = line.checked_sub(1)? as usize;
        let start = *self.starts.get(index)?;
        let end = self.starts.get(index + 1).copied().unwrap_or(text.len());
        self.rows
            .entry(index)
            .or_insert_with(|| Row::new(&text[start..end], start))
            .range(column)
    }
}

impl SourceIndex {
    pub(super) fn source(
        &mut self,
        bundle: &Bundle,
        file: &str,
        line: u32,
        column: u32,
    ) -> Option<WorkflowSourceRef> {
        let text = bundle.file(file)?;
        let range = self
            .files
            .entry(file.to_owned())
            .or_insert_with(|| FileIndex::new(text))
            .range(text, line, column)?;
        Some(WorkflowSourceRef {
            bundle_digest: bundle.digest().into(),
            relative_file: file.into(),
            line,
            range: Some(range),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limits;
    use garcon_contract::workflows::{WorkflowBundle, WorkflowSemanticsVersion};

    #[test]
    fn repeated_proposals_share_the_padded_files_line_and_column_index() {
        let source = WorkflowBundle {
            run_defaults: None,
            entry: "workflow.py".into(),
            files: BTreeMap::from([(
                "workflow.py".into(),
                format!("{}文x\r\n", "\n".repeat(50_000)),
            )]),
            semantics_version: WorkflowSemanticsVersion::Monty,
        };
        let bundle = Bundle::capture(&source, &Limits::SERVER).expect("bundle");
        let mut index = SourceIndex::default();
        for _ in 0..1_000 {
            let range = index
                .source(&bundle, "workflow.py", 50_001, 2)
                .and_then(|site| site.range)
                .expect("loop site");
            assert_eq!((range.start, range.end), (50_003, 50_004));
        }
        assert_eq!(index.files.len(), 1);
        let file = &index.files["workflow.py"];
        assert_eq!(file.starts.len(), 50_001);
        assert_eq!(file.rows.len(), 1);
        assert_eq!(
            file.rows[&50_000].columns.as_deref(),
            Some(&[50_000, 50_003, 50_004][..])
        );
        assert!(index.source(&bundle, "workflow.py", 50_001, 4).is_none());
        assert!(index.source(&bundle, "workflow.py", 50_002, 1).is_none());
    }
}
