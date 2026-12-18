//! State-aware table grid parser

use super::cell::{CellAlign, GridCell};
use super::hline::{clean_cell_content, clean_hline_args, extract_hline_range, HLine};

/// Represents a parsed table row
#[derive(Debug, Clone)]
pub struct GridRow {
    /// Cells in this row
    pub cells: Vec<GridCell>,
    /// Horizontal lines before this row
    pub hlines_before: Vec<HLine>,
}

impl GridRow {
    /// Create a new empty row
    pub fn new() -> Self {
        GridRow {
            cells: Vec::new(),
            hlines_before: Vec::new(),
        }
    }
}

impl Default for GridRow {
    fn default() -> Self {
        Self::new()
    }
}

/// State-aware table grid parser
///
/// This parser maintains a virtual grid state to correctly handle complex
/// LaTeX table features like multirow, multicolumn, and sparse data.
pub struct TableGridParser {
    /// Column coverage tracking: remaining rows each column is covered by a multirow
    col_coverage: Vec<usize>,
    /// Parsed rows
    pub rows: Vec<GridRow>,
    /// Default column alignments from \begin{tabular}{...}
    pub default_alignments: Vec<CellAlign>,
    /// Pending hlines to attach to the next row
    pending_hlines: Vec<HLine>,
    /// Column boundaries carrying a vertical rule, from the `|` separators in the spec.
    vlines: Vec<usize>,
}

impl TableGridParser {
    /// Create a new parser with the given default alignments
    pub fn new(alignments: Vec<CellAlign>) -> Self {
        TableGridParser {
            col_coverage: Vec::new(),
            rows: Vec::new(),
            default_alignments: alignments,
            pending_hlines: Vec::new(),
            vlines: Vec::new(),
        }
    }

    /// Record the vertical rules declared by the column specification.
    pub fn set_vlines(&mut self, vlines: &[usize]) {
        self.vlines = vlines.to_vec();
    }

    /// Add a full horizontal line
    pub fn add_hline(&mut self) {
        self.pending_hlines.push(HLine::full());
    }

    /// Add a partial horizontal line (cline/cmidrule)
    pub fn add_partial_hline(&mut self, start: usize, end: usize) {
        self.pending_hlines.push(HLine::partial(start, end));
    }

    /// Process a row of raw cells
    pub fn process_row(&mut self, raw_cells: Vec<String>) {
        let mut row = GridRow::new();

        // Attach pending hlines
        row.hlines_before.append(&mut self.pending_hlines);

        // Coverage from previous rows applies to this row. Decrement it once
        // per processed row, even when the row is short and omits trailing
        // placeholders for covered columns. Cells authored in this row create
        // coverage for following rows only.
        let previous_coverage = std::mem::take(&mut self.col_coverage);
        let mut next_coverage: Vec<usize> = previous_coverage
            .iter()
            .map(|remaining| remaining.saturating_sub(1))
            .collect();

        let mut input_idx = 0;
        let mut current_col = 0;

        while input_idx < raw_cells.len() {
            let covered = previous_coverage.get(current_col).copied().unwrap_or(0) > 0;
            let raw = &raw_cells[input_idx];
            let cell = GridCell::parse(raw);
            let span = cell.colspan.max(1);

            if current_col + span > next_coverage.len() {
                next_coverage.resize(current_col + span, 0);
            }

            if covered {
                // Column is covered by a previous multirow. Consume the
                // placeholder (e.g., `&` or `\multicolumn{2}{c}{}`) without
                // emitting a cell; Typst handles the spanned area.
                input_idx += 1;
                current_col += span;
            } else {
                let rows_to_cover = cell.rowspan.saturating_sub(1);
                for i in 0..span {
                    // Preserve an active rowspan if a malformed colspan overlaps it.
                    next_coverage[current_col + i] =
                        next_coverage[current_col + i].max(rows_to_cover);
                }

                // Add cell to row (handle backslash artifacts)
                if raw != "\\" {
                    row.cells.push(cell);
                } else {
                    row.cells.push(GridCell::empty());
                }

                input_idx += 1;
                current_col += span;
            }
        }

        self.col_coverage = next_coverage;
        self.rows.push(row);
    }

    /// Whether the source declared any rule of its own, horizontal or vertical.
    fn declares_rules(&self) -> bool {
        !self.vlines.is_empty()
            || !self.pending_hlines.is_empty()
            || self.rows.iter().any(|row| !row.hlines_before.is_empty())
    }

    /// Generate Typst table code
    pub fn generate_typst(&self, col_count: usize) -> String {
        use std::fmt::Write;
        let mut output = String::new();
        let columns = col_count.max(1);

        // Generate columns spec
        let col_tuple: Vec<&str> = vec!["auto"; columns];
        let _ = writeln!(output, "#table(");
        let _ = writeln!(output, "    columns: ({}),", col_tuple.join(", "));

        // LaTeX draws no rules unless asked and `#table` defaults to a full
        // grid, so a source declaring its own must switch the grid off
        // (issue #43). Tables declaring none keep the default.
        if self.declares_rules() {
            let _ = writeln!(output, "    stroke: none,");
            // With the grid off, only these draw the column `|` separators.
            for at in &self.vlines {
                let _ = writeln!(output, "    table.vline(x: {}),", at);
            }
        }

        // Generate alignment spec
        if !self.default_alignments.is_empty() {
            let aligns: Vec<&str> = self
                .default_alignments
                .iter()
                .map(|a| a.to_typst())
                .collect();
            let _ = writeln!(output, "    align: ({}),", aligns.join(", "));
        }

        // Generate rows. Typst fills a table row-major, so a row with fewer cells than the
        // declared column count wraps the next logical row's cells into the same grid row.
        // LaTeX instead leaves the remaining columns of that row empty; emit explicit empty
        // cells for those free trailing slots so the declared grid is preserved. Empty logical
        // rows (including rows whose columns are all covered by active rowspans) are preserved
        // by padding their free slots rather than being dropped.
        let mut occupied = vec![vec![false; columns]; self.rows.len()];
        for (row_index, row) in self.rows.iter().enumerate() {
            // Emit hlines before this row
            for hline in &row.hlines_before {
                let _ = writeln!(output, "    {},", hline.to_typst());
            }

            // Emit cells (and explicit padding for free trailing slots)
            let mut cells_str: Vec<String> = row.cells.iter().map(|c| c.to_typst()).collect();
            let mut column = 0usize;
            for cell in &row.cells {
                while column < columns && occupied[row_index][column] {
                    column += 1;
                }
                if column >= columns {
                    break;
                }
                let colspan = cell.colspan.max(1);
                let rowspan = cell.rowspan.max(1);
                for dr in 0..rowspan {
                    let target_row = row_index + dr;
                    if target_row >= occupied.len() {
                        break;
                    }
                    for dc in 0..colspan {
                        let target_col = column + dc;
                        if target_col < columns {
                            occupied[target_row][target_col] = true;
                        }
                    }
                }
                column += colspan;
            }
            let padding = (column..columns)
                .filter(|&slot| !occupied[row_index][slot])
                .count();
            for _ in 0..padding {
                cells_str.push("[]".to_string());
            }
            if !cells_str.is_empty() {
                let _ = writeln!(output, "    {},", cells_str.join(", "));
            }
        }

        // Emit any remaining pending hlines
        for hline in &self.pending_hlines {
            let _ = writeln!(output, "    {},", hline.to_typst());
        }

        output.push_str(")\n");
        output
    }
}

/// Marker emitted for a full-width rule (`\hline`, `\toprule`, …).
pub(crate) const FULL_RULE_MARKER: &str = "|||HLINE|||";
/// Marker for a partial rule (`\cline`, `\cmidrule`); its range follows in the stream.
pub(crate) const PARTIAL_RULE_MARKER: &str = "|||CHLINE|||";

/// Register every rule in `row_str` in source order, returning the row with the
/// markers — and only a partial rule's own range — removed. A row may carry
/// several rules, and stripping ranges row-wide would eat a cell like `3-4`.
fn collect_rules_and_clean(row_str: &str, parser: &mut TableGridParser) -> String {
    let mut cleaned = String::with_capacity(row_str.len());
    let mut rest = row_str.to_string();

    loop {
        let full_at = rest.find(FULL_RULE_MARKER);
        let partial_at = rest.find(PARTIAL_RULE_MARKER);
        let take_partial = match (full_at, partial_at) {
            (None, None) => break,
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(full), Some(partial)) => partial < full,
        };

        if take_partial {
            let at = partial_at.expect("partial marker present");
            cleaned.push_str(&rest[..at]);
            let after = rest[at + PARTIAL_RULE_MARKER.len()..].to_string();
            match extract_hline_range(&after) {
                Some((start, end)) => parser.add_partial_hline(start, end),
                // A rule whose range we cannot read is still a rule; fall back to full width.
                None => parser.add_hline(),
            }
            // Drop exactly the `(lr)`/`n-m` argument this rule consumed.
            rest = clean_hline_args(&after);
        } else {
            let at = full_at.expect("full marker present");
            cleaned.push_str(&rest[..at]);
            parser.add_hline();
            rest = rest[at + FULL_RULE_MARKER.len()..].to_string();
        }
    }

    cleaned.push_str(&rest);
    cleaned
}

/// Parse table content using the state-aware TableGridParser.
///
/// `vlines` are the column boundaries the `\begin{tabular}{...}` specification
/// marked with `|`; they are drawn explicitly once the default grid is off.
pub fn parse_with_grid_parser(
    content: &str,
    alignments: Vec<CellAlign>,
    vlines: &[usize],
) -> String {
    let col_count = alignments.len().max(1);
    let mut parser = TableGridParser::new(alignments);
    parser.set_vlines(vlines);

    let segments: Vec<&str> = content.split("|||ROW|||").collect();
    let last_index = segments.len().saturating_sub(1);
    for (index, row_str) in segments.into_iter().enumerate() {
        let row_str = row_str.trim();
        if row_str.is_empty() {
            // An interior empty segment is an empty logical row; the final
            // empty segment is just the terminator after the last `\\`.
            if index < last_index {
                parser.process_row(Vec::new());
            }
            continue;
        }

        // Collect every preceding rule in source order, stripping markers and ranges.
        let clean_row = collect_rules_and_clean(row_str, &mut parser);

        if clean_row.trim().is_empty() {
            continue;
        }

        // Split into cells and clean each one
        let raw_cells: Vec<String> = clean_row
            .split("|||CELL|||")
            .map(clean_cell_content)
            .collect();

        parser.process_row(raw_cells);
    }

    // Handle single row without ROW markers (edge case)
    if parser.rows.is_empty() && content.contains("|||CELL|||") {
        let clean_content = content
            .replace(PARTIAL_RULE_MARKER, "")
            .replace(FULL_RULE_MARKER, "");
        let raw_cells: Vec<String> = clean_content
            .split("|||CELL|||")
            .map(clean_cell_content)
            .collect();
        parser.process_row(raw_cells);
    }

    parser.generate_typst(col_count)
}
