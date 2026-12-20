use crate::model::QUARTER;
const UNIT: i64 = QUARTER / 32;
const LOW: f32 = -1e10;
#[derive(Clone, Copy)]
struct Cell {
    begin: f32,
    end: f32,
    previous: i32,
}
const EMPTY: Cell = Cell {
    begin: LOW,
    end: LOW,
    previous: -1,
};
struct Row {
    left: usize,
    cells: Vec<Cell>,
}
fn cell(rows: &[Row], i: usize, t: usize) -> Cell {
    rows.get(i)
        .and_then(|r| t.checked_sub(r.left).and_then(|t| r.cells.get(t)))
        .copied()
        .unwrap_or(EMPTY)
}
fn error(delta: i64) -> f32 {
    let v = (delta.unsigned_abs() as f64 / QUARTER as f64) as f32;
    -v * v
}
fn metric(time: i64, weight: f32) -> f32 {
    if time % QUARTER == 0 {
        return 0.;
    }
    let factor = [(2, -0.05), (4, -0.1), (8, -0.2), (16, -0.4)]
        .into_iter()
        .find(|(div, _)| time % (QUARTER / div) == 0)
        .map_or(-0.8, |(_, v)| v);
    (f64::from((f64::from(weight) * 0.5) as f32) * factor) as f32
}

pub fn optimize(intervals: &mut [(i64, i64)], weight: f32) -> Result<(), String> {
    if intervals.is_empty() {
        return Ok(());
    }
    if !weight.is_finite() || weight <= 0. || intervals.iter().any(|&(a, b)| b < a) {
        return Err("Invalid quantization intervals".into());
    }
    let origin = ((intervals[0].0 as f64 / UNIT as f64).round() as i64)
        .checked_mul(UNIT)
        .ok_or("Quantization time overflow")?;
    let finish = intervals
        .last()
        .unwrap()
        .1
        .checked_sub(origin)
        .ok_or("Quantization time overflow")?;
    let total = (finish as f64 / UNIT as f64).round() as i64;
    if total < 1 {
        return Err("Selected notes are too short to quantize".into());
    }
    let total = usize::try_from(total).map_err(|_| "Quantization time overflow")?;
    if total > 2_000_000 {
        return Err("Selected quantization range is too large".into());
    }
    let mut values = Vec::with_capacity(intervals.len());
    let mut rows = Vec::with_capacity(intervals.len());
    let mut count = 0usize;
    for (i, &(a, b)) in intervals.iter().enumerate() {
        let a = if i == 0 { origin } else { a };
        let b = b.max(a);
        let a = a.checked_sub(origin).ok_or("Quantization time overflow")?;
        let b = b.checked_sub(origin).ok_or("Quantization time overflow")?;
        let left = (a / UNIT - 16).max(0) as usize;
        let right = ((b / UNIT + 16).max(0) as usize).min(total);
        let length = right.saturating_sub(left);
        count = count
            .checked_add(length)
            .filter(|&n| n <= 8_000_000)
            .ok_or("Selected quantization range is too large")?;
        let mut cells = Vec::new();
        cells
            .try_reserve_exact(length)
            .map_err(|_| "Cannot allocate quantization workspace")?;
        cells.resize(length, EMPTY);
        rows.push(Row { left, cells });
        values.push((a, b));
    }
    let mut active = vec![(usize::MAX, 0usize); total];
    for (i, row) in rows.iter().enumerate() {
        for (first, last) in
            &mut active[row.left.min(total)..(row.left + row.cells.len()).min(total)]
        {
            *first = (*first).min(i);
            *last = (*last).max(i + 1);
        }
    }
    for (t, active_note) in active.iter().enumerate().take(total) {
        let (first, last) = *active_note;
        for i in first.min(last)..last {
            let (a, b) = values[i];
            let Some(offset) = t
                .checked_sub(rows[i].left)
                .filter(|&o| o < rows[i].cells.len())
            else {
                continue;
            };
            let time = (t as i64) * UNIT;
            let local = metric(origin + time, weight) + (f64::from(error(time - a)) * 0.5) as f32;
            let begin = if i == 0 && t == 0 {
                local
            } else if i == 0 || t == 0 {
                LOW
            } else {
                local + cell(&rows, i - 1, t - 1).end
            };
            rows[i].cells[offset].begin = begin;
            let mut best = LOW;
            let mut previous = i as i32 - 1;
            for length in ((b - a) / UNIT - 16).max(1)..(b - a) / UNIT + 16 {
                let Some(start) = (t + 1).checked_sub(length as usize) else {
                    break;
                };
                let score = cell(&rows, i, start).begin + error(length * UNIT - b + a);
                if score > best {
                    best = score;
                    previous = start as i32;
                }
            }
            let end = metric(origin + time + UNIT, weight)
                + ((f64::from(error(time + UNIT - b)) * 0.5) as f32 + best);
            rows[i].cells[offset] = Cell {
                begin,
                end,
                previous,
            };
        }
    }
    if cell(&rows, rows.len() - 1, total - 1).end < -1e9 {
        return Err("No valid rhythmic quantization for the selection".into());
    }
    let mut clock = total - 1;
    let mut end = origin + (total as i64) * UNIT;
    for i in (0..rows.len()).rev() {
        let start = usize::try_from(cell(&rows, i, clock).previous)
            .map_err(|_| "Invalid quantization path")?;
        let begin = origin + (start as i64) * UNIT;
        intervals[i] = (begin, end);
        end = begin;
        clock = start.saturating_sub(1);
    }
    Ok(())
}
