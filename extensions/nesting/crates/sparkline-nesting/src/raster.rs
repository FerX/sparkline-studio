//! Bitmap first-fit placement.
//!
//! Every allowed orientation of every piece type is drawn once into a bitmap
//! that covers the piece and half the required spacing. A sheet is a bitmap of
//! the cells already taken. A pose is admitted only when the two share no cell,
//! so admitted pieces are at least the spacing apart. The bitmaps only propose:
//! the independent verifier still certifies the published transforms.
//!
//! Copies cost almost nothing. A sheet only fills up, so a pose refused for one
//! copy stays refused for every later copy of the same shape. Each shape
//! remembers where its scan stopped on each sheet and continues from there:
//! the scan work depends on the number of different shapes, not on quantities.

use crate::dto::*;
use crate::geom::{bounds, region_area, transform_region, EPS};
use crate::search::SearchResult;
use crate::service::{CancellationToken, NestError, ProgressSink};

/// Extra half-gap, so an admitted pose never relies on an exact cell edge.
const SAFETY_MM: f64 = 1e-6;
/// Cells aimed at for the largest sheet. Bounds memory and scan time.
const TARGET_CELLS: f64 = 1_000_000.0;
const MIN_CELL_MM: f64 = 0.1;
/// Bitmap tests between two budget checks.
const CHECK_STRIDE: u32 = 512;

type Check<'a> = &'a dyn Fn() -> Result<(), NestError>;

#[derive(Clone, PartialEq)]
struct Bitmap {
    width: usize,
    height: usize,
    stride: usize,
    words: Vec<u64>,
}

impl Bitmap {
    fn new(width: usize, height: usize) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let stride = width.div_ceil(64);
        Self {
            width,
            height,
            stride,
            words: vec![0; stride * height],
        }
    }

    fn row(&self, row: usize) -> &[u64] {
        &self.words[row * self.stride..(row + 1) * self.stride]
    }

    /// Sets the cells `from..=to` of a row; anything outside the bitmap is dropped.
    fn fill(&mut self, row: i64, from: i64, to: i64) {
        if row < 0 || row >= self.height as i64 || to < 0 || from >= self.width as i64 {
            return;
        }
        let from = from.max(0) as usize;
        let to = (to as usize).min(self.width - 1);
        if from > to {
            return;
        }
        let base = row as usize * self.stride;
        let (first, last) = (from / 64, to / 64);
        for word in first..=last {
            let low = if word == first { from % 64 } else { 0 };
            let high = if word == last { to % 64 } else { 63 };
            let mask = (u64::MAX >> (63 - high)) & (u64::MAX << low);
            self.words[base + word] |= mask;
        }
    }

    /// The bits `from..from + 64` of a row; bits past the row read as free.
    fn window(row: &[u64], from: usize) -> u64 {
        let word = from / 64;
        let shift = from % 64;
        let low = row.get(word).copied().unwrap_or(0) >> shift;
        if shift == 0 {
            low
        } else {
            low | (row.get(word + 1).copied().unwrap_or(0) << (64 - shift))
        }
    }

    /// The first row of `piece`, placed with its first cell at `(x, y)`, that
    /// shares a cell with this bitmap; `None` when the pose is free.
    fn first_hit(&self, piece: &Bitmap, x: usize, y: usize) -> Option<usize> {
        for r in 0..piece.height {
            let mine = self.row(y + r);
            for (k, &bits) in piece.row(r).iter().enumerate() {
                if bits != 0 && Self::window(mine, x + k * 64) & bits != 0 {
                    return Some(r);
                }
            }
        }
        None
    }

    #[cfg(test)]
    fn hits(&self, piece: &Bitmap, x: usize, y: usize) -> bool {
        self.first_hit(piece, x, y).is_some()
    }

    fn stamp(&mut self, piece: &Bitmap, x: usize, y: usize) {
        let shift = x % 64;
        for r in 0..piece.height {
            let base = (y + r) * self.stride + x / 64;
            for (k, &bits) in piece.row(r).iter().enumerate() {
                if bits == 0 {
                    continue;
                }
                self.words[base + k] |= bits << shift;
                if shift != 0 && bits >> (64 - shift) != 0 {
                    self.words[base + k + 1] |= bits >> (64 - shift);
                }
            }
        }
    }

    /// First start `s >= from`, `s <= last`, with `len` free cells in `row`.
    fn free_run(&self, row: usize, from: usize, len: usize, last: usize) -> Option<usize> {
        let cells = self.row(row);
        let mut start = from;
        'search: while start <= last {
            // Look for the last taken cell inside the wanted run.
            let mut offset = len;
            while offset > 0 {
                let chunk = offset.min(64);
                offset -= chunk;
                let mut bits = Self::window(cells, start + offset);
                if chunk < 64 {
                    bits &= (1u64 << chunk) - 1;
                }
                if bits != 0 {
                    start += offset + (64 - bits.leading_zeros() as usize);
                    // Skip the taken cells that follow at once.
                    loop {
                        let taken = Self::window(cells, start);
                        let run = (!taken).trailing_zeros() as usize;
                        start += run;
                        if run < 64 || start > last {
                            continue 'search;
                        }
                    }
                }
            }
            return Some(start);
        }
        None
    }
}

/// How a pass reads the sheet: rows of the page, or its columns.
#[derive(Clone, Copy, PartialEq)]
enum Scan {
    Rows,
    Columns,
}

impl Scan {
    /// Sheet coordinates to scan coordinates: the scan always runs along `u`.
    fn map(self, point: Point) -> [f64; 2] {
        match self {
            Self::Rows => [point.x, point.y],
            Self::Columns => [point.y, point.x],
        }
    }
    fn pair(self, value: [f64; 2]) -> [f64; 2] {
        match self {
            Self::Rows => value,
            Self::Columns => [value[1], value[0]],
        }
    }
}

struct Raster {
    scan: Scan,
    cell: f64,
    /// Half the spacing plus the safety gap, added around everything drawn.
    reach: f64,
    holes: bool,
}

impl Raster {
    /// Draws every cell the regions touch, grown by `reach`. `origin` is the
    /// scan-space corner of cell (0, 0).
    fn draw<'a>(
        &self,
        bitmap: &mut Bitmap,
        regions: impl Iterator<Item = &'a Region>,
        origin: [f64; 2],
        check: Check,
    ) -> Result<(), NestError> {
        let cell = self.cell;
        let rows = bitmap.height as i64;
        let mut crossings: Vec<Vec<f64>> = vec![Vec::new(); bitmap.height];
        for region in regions {
            check()?;
            for row in &mut crossings {
                row.clear();
            }
            let rings =
                std::iter::once(&region.outer).chain(region.holes.iter().filter(|_| self.holes));
            for ring in rings {
                let mut steps = 0u32;
                for (a, b) in ring
                    .iter()
                    .zip(ring.iter().cycle().skip(1))
                    .take(ring.len())
                {
                    steps += 1;
                    if steps % 64 == 0 {
                        check()?;
                    }
                    let a = self.scan.map(*a);
                    let b = self.scan.map(*b);
                    // The outline, grown by `reach` on every side.
                    let low = a[1].min(b[1]) - self.reach;
                    let high = a[1].max(b[1]) + self.reach;
                    let first = (((low - origin[1]) / cell).floor() as i64).max(0);
                    let last = (((high - origin[1]) / cell).floor() as i64).min(rows - 1);
                    let rise = b[1] - a[1];
                    for row in first..=last {
                        let band = [
                            origin[1] + row as f64 * cell - self.reach,
                            origin[1] + (row + 1) as f64 * cell + self.reach,
                        ];
                        let (from, to) = if rise.abs() < 1e-12 {
                            (a[0].min(b[0]), a[0].max(b[0]))
                        } else {
                            let t0 = ((band[0] - a[1]) / rise).clamp(0.0, 1.0);
                            let t1 = ((band[1] - a[1]) / rise).clamp(0.0, 1.0);
                            let x0 = a[0] + t0 * (b[0] - a[0]);
                            let x1 = a[0] + t1 * (b[0] - a[0]);
                            (x0.min(x1), x0.max(x1))
                        };
                        bitmap.fill(
                            row,
                            ((from - self.reach - origin[0]) / cell).floor() as i64,
                            ((to + self.reach - origin[0]) / cell).floor() as i64,
                        );
                    }
                    // Where the edge crosses the centre line of each row.
                    if rise.abs() >= 1e-12 {
                        let (bottom, top) = (a[1].min(b[1]), a[1].max(b[1]));
                        let first = (((bottom - origin[1]) / cell - 0.5).ceil() as i64).max(0);
                        let last = (((top - origin[1]) / cell - 0.5).floor() as i64).min(rows - 1);
                        for row in first..=last {
                            let y = origin[1] + (row as f64 + 0.5) * cell;
                            if (a[1] > y) != (b[1] > y) {
                                crossings[row as usize]
                                    .push(a[0] + (y - a[1]) * (b[0] - a[0]) / rise);
                            }
                        }
                    }
                }
            }
            // The inside: cells whose centre lies in the material.
            for (row, xs) in crossings.iter_mut().enumerate() {
                if xs.len() < 2 {
                    continue;
                }
                xs.sort_by(f64::total_cmp);
                for pair in xs.chunks_exact(2) {
                    bitmap.fill(
                        row as i64,
                        ((pair[0] - origin[0]) / cell - 0.5).ceil() as i64,
                        ((pair[1] - origin[0]) / cell - 0.5).floor() as i64,
                    );
                }
            }
        }
        Ok(())
    }
}

/// One orientation of a piece type, ready to be tried on any sheet.
#[derive(Clone, PartialEq)]
struct Shape {
    angle: f64,
    /// Scan-space size of the rotated footprint.
    size: [f64; 2],
    bitmap: Bitmap,
    /// The widest filled run of every row: `(first cell, length)`. A pose is
    /// possible only where the sheet has that many free cells in that row.
    runs: Vec<(usize, usize)>,
    /// The row with the widest run of all, tried first.
    probe: usize,
}

struct Kind<'a> {
    piece: &'a Piece,
    area: f64,
    /// Pieces drawn alike share one scan memory.
    class: usize,
    shapes: Vec<Shape>,
    /// Sheet-space corner of each shape's rotated footprint, by shape.
    corners: Vec<[f64; 2]>,
}

/// The widest filled run of every row, as `(first cell, length)`.
fn widest_runs(bitmap: &Bitmap) -> Vec<(usize, usize)> {
    (0..bitmap.height)
        .map(|row| {
            let cells = bitmap.row(row);
            let mut best = (0, 0);
            let mut x = 0;
            while x < bitmap.width {
                let bits = Bitmap::window(cells, x);
                if bits & 1 == 0 {
                    x += (bits.trailing_zeros() as usize).max(1);
                    continue;
                }
                let start = x;
                loop {
                    let run = (!Bitmap::window(cells, x)).trailing_zeros() as usize;
                    x += run;
                    if run < 64 || x >= bitmap.width {
                        break;
                    }
                }
                let end = x.min(bitmap.width);
                if end - start > best.1 {
                    best = (start, end - start);
                }
            }
            best
        })
        .collect()
}

fn build_kinds<'a>(
    request: &'a NestRequest,
    raster: &Raster,
    check: Check,
) -> Result<Vec<Kind<'a>>, NestError> {
    let mut kinds: Vec<Kind<'a>> = Vec::with_capacity(request.pieces.len());
    let margin = request.options.edge_margin_mm * 2.0;
    let rooms: Vec<[f64; 2]> = request
        .sheets
        .iter()
        .map(|sheet| {
            raster
                .scan
                .pair([sheet.size_mm[0] - margin, sheet.size_mm[1] - margin])
        })
        .collect();
    for piece in &request.pieces {
        check()?;
        let pivot = piece.pivot_mm.unwrap_or(Point { x: 0.0, y: 0.0 });
        let mut shapes: Vec<Shape> = Vec::new();
        let mut corners = Vec::new();
        for &angle in &piece.allowed_rotations_deg {
            check()?;
            let turned: Vec<_> = piece
                .footprint()
                .map(|region| {
                    transform_region(
                        region,
                        pivot,
                        RigidTransform {
                            rotation_deg: angle,
                            translation_mm: Point { x: 0.0, y: 0.0 },
                        },
                    )
                })
                .collect();
            let b = bounds(&turned);
            let corner = raster.scan.pair([b[0], b[1]]);
            let size = raster.scan.pair([b[2] - b[0], b[3] - b[1]]);
            // An orientation larger than every sheet is never drawn: its
            // bitmap could be far larger than any sheet's.
            if !rooms
                .iter()
                .any(|room| (0..2).all(|axis| room[axis] - size[axis] + EPS * 0.5 >= 0.0))
            {
                continue;
            }
            let cells = |side: f64| ((side + 2.0 * raster.reach) / raster.cell).ceil() as usize + 1;
            let mut bitmap = Bitmap::new(cells(size[0]), cells(size[1]));
            raster.draw(
                &mut bitmap,
                turned.iter(),
                [corner[0] - raster.reach, corner[1] - raster.reach],
                check,
            )?;
            // A symmetric piece draws the same bitmap at several angles.
            if shapes
                .iter()
                .any(|known| known.size == size && known.bitmap == bitmap)
            {
                continue;
            }
            let runs = widest_runs(&bitmap);
            let probe = (0..runs.len()).max_by_key(|&row| runs[row].1).unwrap_or(0);
            shapes.push(Shape {
                angle,
                size,
                bitmap,
                runs,
                probe,
            });
            corners.push([b[0], b[1]]);
        }
        let class = kinds
            .iter()
            .find(|known| known.shapes == shapes)
            .map_or(kinds.len(), |known| known.class);
        kinds.push(Kind {
            piece,
            area: piece.regions.iter().map(region_area).sum(),
            class,
            shapes,
            corners,
        });
    }
    Ok(kinds)
}

struct Board<'a> {
    instance_id: String,
    sheet: &'a Sheet,
    /// Scan-space room between the margins.
    room: [f64; 2],
    /// The sheet before any piece: its obstacles.
    blocked: Bitmap,
}

fn build_boards<'a>(
    request: &'a NestRequest,
    raster: &Raster,
    check: Check,
) -> Result<Vec<Board<'a>>, NestError> {
    let margin = request.options.edge_margin_mm;
    let mut boards = Vec::new();
    for sheet in &request.sheets {
        check()?;
        let room = raster.scan.pair([
            sheet.size_mm[0] - 2.0 * margin,
            sheet.size_mm[1] - 2.0 * margin,
        ]);
        let cells =
            |side: f64| ((side.max(0.0) + 2.0 * raster.reach) / raster.cell).ceil() as usize + 3;
        let mut blocked = Bitmap::new(cells(room[0]), cells(room[1]));
        // Cell (0, 0) starts half a spacing before the margin, so a piece drawn
        // with its own half spacing sits exactly on the margin.
        let origin = [margin - raster.reach, margin - raster.reach];
        raster.draw(&mut blocked, sheet.obstacles.iter(), origin, check)?;
        for index in 0..sheet.quantity {
            if boards.len() >= request.options.max_pages as usize {
                break;
            }
            boards.push(Board {
                instance_id: format!("{}#{}", sheet.sheet_id, index + 1),
                sheet,
                room,
                blocked: blocked.clone(),
            });
        }
    }
    Ok(boards)
}

/// Where the scan of one shape stopped on one sheet.
#[derive(Clone, Copy, Default)]
struct Cursor {
    row: usize,
    column: usize,
    exhausted: bool,
}

struct Work<'a> {
    check: Check<'a>,
    /// Bitmap tests done; the budget is read every `CHECK_STRIDE` of them.
    tests: u64,
    pending: u32,
}

impl Work<'_> {
    fn step(&mut self) -> Result<(), NestError> {
        self.tests += 1;
        self.pending += 1;
        if self.pending >= CHECK_STRIDE {
            self.pending = 0;
            (self.check)()?;
        }
        Ok(())
    }
}

/// Next free pose of `shape` on a sheet, reading rows from the cursor on.
fn find(
    shape: &Shape,
    taken: &Bitmap,
    room: [f64; 2],
    cell: f64,
    cursor: &mut Cursor,
    work: &mut Work,
) -> Result<Option<(usize, usize)>, NestError> {
    if cursor.exhausted {
        return Ok(None);
    }
    let last = |axis: usize| -> Option<usize> {
        let slack = room[axis] - shape.size[axis] + EPS * 0.5;
        let cells = match axis {
            0 => taken.width.checked_sub(shape.bitmap.width)?,
            _ => taken.height.checked_sub(shape.bitmap.height)?,
        };
        (slack >= 0.0).then(|| ((slack / cell).floor() as usize).min(cells))
    };
    let (Some(last_column), Some(last_row)) = (last(0), last(1)) else {
        cursor.exhausted = true;
        return Ok(None);
    };
    // The next column where one row of the shape has room at all.
    let room_for = |row: usize, sheet_row: usize, from: usize| {
        let (start, len) = shape.runs[row];
        taken
            .free_run(sheet_row + row, from + start, len, last_column + start)
            .map(|free| free - start)
    };
    while cursor.row <= last_row {
        let mut column = Some(cursor.column);
        while let Some(from) = column.filter(|from| *from <= last_column) {
            work.step()?;
            // Start where the widest part of the shape fits.
            let Some(free) = room_for(shape.probe, cursor.row, from) else {
                break;
            };
            match taken.first_hit(&shape.bitmap, free, cursor.row) {
                None => {
                    cursor.column = free;
                    return Ok(Some((free, cursor.row)));
                }
                // Move on to where the row that collided fits.
                Some(row) => column = room_for(row, cursor.row, free + 1),
            }
        }
        cursor.row += 1;
        cursor.column = 0;
    }
    cursor.exhausted = true;
    Ok(None)
}

#[derive(Clone, Copy)]
enum Order {
    Area,
    LongSide,
    Box,
}

#[derive(Clone)]
struct Placed {
    kind: usize,
    copy: u32,
    board: usize,
    shape: usize,
    cell: [usize; 2],
}

struct Layout {
    placed: Vec<Placed>,
    unplaced: Vec<(usize, u32)>,
    /// Smaller is better: left out, sheet area, sheets, stock, envelope.
    score: [f64; 5],
}

/// What one run places.
#[derive(Clone, Copy)]
enum Plan {
    /// Every piece with its own quantity, one type after the other; what finds
    /// no room is reported and the run goes on.
    Quantities,
    /// The same number of copies of every type, or nothing.
    Copies(u32),
    /// One complete set after the other until one no longer fits.
    Sets,
}

/// The sheets while one run fills them. Cells are only ever taken, so the scan
/// positions stay valid for every later copy of the same shape.
struct Filling {
    cursors: Vec<Cursor>,
    most_shapes: usize,
    taken: Vec<Bitmap>,
    placed: Vec<Placed>,
}

impl Filling {
    fn new(pass: &Pass) -> Self {
        let classes = pass
            .kinds
            .iter()
            .map(|kind| kind.class)
            .max()
            .map_or(0, |c| c + 1);
        let most_shapes = pass
            .kinds
            .iter()
            .map(|kind| kind.shapes.len())
            .max()
            .unwrap_or(0);
        Self {
            cursors: vec![Cursor::default(); classes * most_shapes * pass.boards.len()],
            most_shapes,
            taken: pass
                .boards
                .iter()
                .map(|board| board.blocked.clone())
                .collect(),
            placed: Vec::new(),
        }
    }

    /// Places one copy on the first sheet that has room for it.
    fn place(
        &mut self,
        pass: &Pass,
        kind_index: usize,
        copy: u32,
        work: &mut Work,
        attempts: &mut u64,
    ) -> Result<bool, NestError> {
        let kind = &pass.kinds[kind_index];
        for (board_index, board) in pass.boards.iter().enumerate() {
            let mut best: Option<([usize; 3], usize)> = None;
            for (shape_index, shape) in kind.shapes.iter().enumerate() {
                *attempts += 1;
                let cursor = &mut self.cursors[(kind.class * self.most_shapes + shape_index)
                    * pass.boards.len()
                    + board_index];
                if let Some((column, row)) = find(
                    shape,
                    &self.taken[board_index],
                    board.room,
                    pass.raster.cell,
                    cursor,
                    work,
                )? {
                    // Keep the sheet's filled edge as low as possible.
                    let rank = [row + shape.bitmap.height, row, column];
                    if best.as_ref().is_none_or(|known| rank < known.0) {
                        best = Some((rank, shape_index));
                    }
                }
            }
            if let Some(([_, row, column], shape_index)) = best {
                self.taken[board_index].stamp(&kind.shapes[shape_index].bitmap, column, row);
                self.placed.push(Placed {
                    kind: kind_index,
                    copy,
                    board: board_index,
                    shape: shape_index,
                    cell: [column, row],
                });
                return Ok(true);
            }
        }
        Ok(false)
    }
}

struct Pass<'a> {
    request: &'a NestRequest,
    raster: Raster,
    kinds: Vec<Kind<'a>>,
    boards: Vec<Board<'a>>,
}

impl<'a> Pass<'a> {
    fn new(
        request: &'a NestRequest,
        scan: Scan,
        cell: f64,
        check: Check,
    ) -> Result<Self, NestError> {
        let raster = Raster {
            scan,
            cell,
            reach: request.options.spacing_mm * 0.5 + SAFETY_MM,
            holes: request.options.allow_parts_in_holes,
        };
        Ok(Self {
            kinds: build_kinds(request, &raster, check)?,
            boards: build_boards(request, &raster, check)?,
            request,
            raster,
        })
    }

    /// Kinds in the order one run places them, largest first.
    fn sequence(&self, order: Order) -> Vec<usize> {
        let mut sequence: Vec<usize> = (0..self.kinds.len()).collect();
        let key = |kind: &Kind| {
            let size = kind.shapes.first().map_or([0.0; 2], |shape| shape.size);
            match order {
                Order::Area => kind.area,
                Order::LongSide => size[0].max(size[1]),
                Order::Box => size[0] * size[1],
            }
        };
        sequence.sort_by(|a, b| {
            key(&self.kinds[*b]).total_cmp(&key(&self.kinds[*a])).then(
                self.kinds[*a]
                    .piece
                    .piece_id
                    .cmp(&self.kinds[*b].piece.piece_id),
            )
        });
        sequence
    }

    /// One run of `plan`. `None` when the plan asks for all or nothing and a
    /// piece found no room.
    fn run(
        &self,
        order: Order,
        plan: Plan,
        work: &mut Work,
        cancel: &CancellationToken,
        progress: &dyn ProgressSink,
        attempts: &mut u64,
    ) -> Result<Option<Layout>, NestError> {
        let sequence = self.sequence(order);
        let copies = |kind: &Kind| match plan {
            Plan::Quantities | Plan::Sets => kind.piece.quantity,
            Plan::Copies(copies) => copies.min(kind.piece.quantity),
        };
        let total: usize = self.kinds.iter().map(|kind| copies(kind) as usize).sum();
        let mut filling = Filling::new(self);
        let mut unplaced = Vec::new();
        let mut step = |filling: &mut Filling, kind: usize, copy: u32, work: &mut Work| {
            cancel.check()?;
            (work.check)()?;
            let placed = filling.place(self, kind, copy, work, attempts)?;
            progress.event(ProgressEvent::Search {
                placed: filling.placed.len(),
                total,
                candidates_tested: *attempts,
            });
            Ok::<bool, NestError>(placed)
        };
        match plan {
            Plan::Quantities | Plan::Copies(_) => {
                for &kind in &sequence {
                    for copy in 0..copies(&self.kinds[kind]) {
                        if step(&mut filling, kind, copy, work)? {
                            continue;
                        }
                        if matches!(plan, Plan::Copies(_)) {
                            return Ok(None);
                        }
                        unplaced.push((kind, copy));
                    }
                }
            }
            Plan::Sets => {
                let sets = self
                    .kinds
                    .iter()
                    .map(|kind| kind.piece.quantity)
                    .min()
                    .unwrap_or(0);
                let mut complete = 0;
                'sets: while complete < sets {
                    let before = filling.placed.len();
                    for &kind in &sequence {
                        if !step(&mut filling, kind, complete, work)? {
                            // The set that no longer fits leaves nothing behind.
                            filling.placed.truncate(before);
                            break 'sets;
                        }
                    }
                    complete += 1;
                }
                for &kind in &sequence {
                    unplaced.extend(
                        (complete..self.kinds[kind].piece.quantity).map(|copy| (kind, copy)),
                    );
                }
            }
        }
        if let Plan::Copies(placed) = plan {
            for &kind in &sequence {
                unplaced.extend((placed..self.kinds[kind].piece.quantity).map(|copy| (kind, copy)));
            }
        }
        let margin = self.request.options.edge_margin_mm * 2.0;
        let mut extents: Vec<Option<[f64; 4]>> = vec![None; self.boards.len()];
        for pose in &filling.placed {
            let size = self.kinds[pose.kind].shapes[pose.shape].size;
            let low = [
                pose.cell[0] as f64 * self.raster.cell,
                pose.cell[1] as f64 * self.raster.cell,
            ];
            let b = [low[0], low[1], low[0] + size[0], low[1] + size[1]];
            let extent = extents[pose.board].get_or_insert(b);
            *extent = [
                extent[0].min(b[0]),
                extent[1].min(b[1]),
                extent[2].max(b[2]),
                extent[3].max(b[3]),
            ];
        }
        let mut score = [unplaced.len() as f64, 0.0, 0.0, 0.0, 0.0];
        for (board, extent) in self.boards.iter().zip(&extents) {
            if let Some(b) = extent {
                score[1] += board.sheet.size_mm[0] * board.sheet.size_mm[1];
                score[2] += 1.0;
                score[3] += (b[2] - b[0] + margin) * (b[3] - b[1] + margin);
                score[4] += (b[2] - b[0]) * (b[3] - b[1]);
            }
        }
        Ok(Some(Layout {
            placed: filling.placed,
            unplaced,
            score,
        }))
    }

    fn placement(&self, pose: &Placed) -> Placement {
        let kind = &self.kinds[pose.kind];
        let board = &self.boards[pose.board];
        let margin = self.request.options.edge_margin_mm;
        let corner = kind.corners[pose.shape];
        let cell = self.raster.scan.pair([
            pose.cell[0] as f64 * self.raster.cell,
            pose.cell[1] as f64 * self.raster.cell,
        ]);
        Placement {
            instance_id: format!("{}#{}", kind.piece.piece_id, pose.copy + 1),
            piece_id: kind.piece.piece_id.clone(),
            member_ids: kind.piece.member_ids.clone(),
            sheet_instance_id: board.instance_id.clone(),
            sheet_id: board.sheet.sheet_id.clone(),
            transform: RigidTransform {
                rotation_deg: kind.shapes[pose.shape].angle,
                translation_mm: Point {
                    x: margin + cell[0] - corner[0],
                    y: margin + cell[1] - corner[1],
                },
            },
        }
    }
}

fn cell_size(request: &NestRequest) -> f64 {
    let margin = request.options.edge_margin_mm;
    let largest = request
        .sheets
        .iter()
        .map(|sheet| {
            (sheet.size_mm[0] - 2.0 * margin).max(0.0) * (sheet.size_mm[1] - 2.0 * margin).max(0.0)
        })
        .fold(0.0, f64::max);
    (largest / TARGET_CELLS).sqrt().max(MIN_CELL_MM)
}

fn better(a: &[f64; 5], b: &[f64; 5]) -> bool {
    a.iter()
        .zip(b)
        .find(|(a, b)| (*a - *b).abs() > 1e-7)
        .is_some_and(|(a, b)| a < b)
}

/// Runs the bitmap passes and returns the best layout found.
///
/// The first pass always completes or fails with the budget error. Later
/// passes only try to improve it: a budget that ends during one of them keeps
/// the best completed layout.
///
/// With `equal_sets` the layout holds the same number of copies of every type.
/// Complete sets are placed one after the other first; then one more copy of
/// every type is tried, type by type, for as long as everything still fits.
pub(crate) fn run_raster(
    request: &NestRequest,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    check_budget: &dyn Fn() -> Result<(), NestError>,
    equal_sets: bool,
) -> Result<SearchResult, NestError> {
    let total: usize = request.pieces.iter().map(|p| p.quantity as usize).sum();
    let cell = cell_size(request);
    let mut work = Work {
        check: check_budget,
        tests: 0,
        pending: 0,
    };
    let mut attempts = 0u64;
    let mut passes: Vec<Pass> = Vec::new();
    let mut best: Option<(usize, Layout)> = None;
    let mut timed_out = false;
    let orders = [Order::Area, Order::LongSide, Order::Box];
    let plan = if equal_sets {
        Plan::Sets
    } else {
        Plan::Quantities
    };
    'passes: for scan in [Scan::Rows, Scan::Columns] {
        let pass = match Pass::new(request, scan, cell, check_budget) {
            Ok(pass) => pass,
            Err(NestError::TimeBudget) if best.is_some() => {
                timed_out = true;
                break;
            }
            Err(error) => return Err(error),
        };
        if passes.is_empty() {
            progress.event(ProgressEvent::Prepare {
                expanded_pieces: total,
                sheet_instances: pass.boards.len(),
            });
            if pass.boards.is_empty() {
                return Err(NestError::InvalidInput("no usable sheet instances".into()));
            }
        }
        passes.push(pass);
        let index = passes.len() - 1;
        for order in orders {
            let layout =
                match passes[index].run(order, plan, &mut work, cancel, progress, &mut attempts) {
                    Ok(Some(layout)) => layout,
                    Ok(None) => continue,
                    Err(NestError::TimeBudget) if best.is_some() => {
                        timed_out = true;
                        break 'passes;
                    }
                    Err(error) => return Err(error),
                };
            if best
                .as_ref()
                .is_none_or(|known| better(&layout.score, &known.1.score))
            {
                best = Some((index, layout));
            }
        }
    }
    if equal_sets && !timed_out {
        let kinds = request.pieces.len().max(1);
        let most = request.pieces.iter().map(|p| p.quantity).min().unwrap_or(0);
        let mut sets = best
            .as_ref()
            .map_or(0, |(_, layout)| (layout.placed.len() / kinds) as u32);
        'more: while sets < most {
            for (index, pass) in passes.iter().enumerate() {
                for order in orders {
                    let plan = Plan::Copies(sets + 1);
                    match pass.run(order, plan, &mut work, cancel, progress, &mut attempts) {
                        Ok(Some(layout)) => {
                            best = Some((index, layout));
                            sets += 1;
                            continue 'more;
                        }
                        Ok(None) => {}
                        Err(NestError::TimeBudget) => {
                            timed_out = true;
                            break 'more;
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
            break;
        }
    }
    cancel.check()?;
    let (index, layout) = best.expect("the first pass ran or returned its error");
    let pass = &passes[index];
    let mut placements: Vec<Placement> = layout
        .placed
        .iter()
        .map(|pose| pass.placement(pose))
        .collect();
    let mut unplaced: Vec<Unplaced> = layout
        .unplaced
        .iter()
        .map(|&(kind, copy)| {
            let piece = pass.kinds[kind].piece;
            Unplaced {
                instance_id: format!("{}#{}", piece.piece_id, copy + 1),
                piece_id: piece.piece_id.clone(),
                reason_code: "no-feasible-placement".into(),
                explanation:
                    "No verified placement was found within the finite sheets and allowed rotations."
                        .into(),
            }
        })
        .collect();
    if !unplaced.is_empty() && request.options.incomplete_policy == IncompletePolicy::RejectPartial
    {
        for placement in placements.drain(..) {
            unplaced.push(Unplaced {
                instance_id: placement.instance_id,
                piece_id: placement.piece_id,
                reason_code: "partial-rejected".into(),
                explanation:
                    "No transforms are returned because the request requires an all-or-nothing layout."
                        .into(),
            });
        }
    }
    let area = placements
        .iter()
        .filter_map(|p| {
            request
                .pieces
                .iter()
                .find(|piece| piece.piece_id == p.piece_id)
        })
        .map(|piece| piece.regions.iter().map(region_area).sum::<f64>())
        .sum();
    Ok(SearchResult {
        placements,
        unplaced,
        candidates: attempts,
        area,
        timed_out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Quiet;
    impl ProgressSink for Quiet {
        fn event(&self, _: ProgressEvent) {}
    }

    fn ell(quantity: u32) -> NestRequest {
        let outer = [
            (0., 0.),
            (30., 0.),
            (30., 10.),
            (10., 10.),
            (10., 30.),
            (0., 30.),
        ];
        NestRequest {
            schema_version: SCHEMA_VERSION,
            operation_id: "op".into(),
            document_id: "doc".into(),
            document_revision: 1,
            job_id: "job".into(),
            pieces: vec![Piece {
                clearance: Vec::new(),
                piece_id: "l".into(),
                member_ids: vec!["l".into()],
                group_id: None,
                regions: vec![Region {
                    outer: outer.iter().map(|&(x, y)| Point { x, y }).collect(),
                    holes: vec![],
                    authority: GeometryAuthority::ExactPolygon,
                }],
                quantity,
                pivot_mm: None,
                allowed_rotations_deg: vec![0., 180.],
            }],
            sheets: vec![Sheet {
                sheet_id: "page".into(),
                size_mm: [400., 400.],
                quantity: 20,
                obstacles: vec![],
            }],
            options: NestOptions {
                max_pages: 20,
                ..NestOptions::default()
            },
            work_budget: WorkBudget::default(),
        }
    }

    fn tests_for(quantity: u32) -> (u64, usize, usize) {
        let request = ell(quantity);
        let check = || Ok(());
        let pass = Pass::new(&request, Scan::Rows, cell_size(&request), &check).unwrap();
        let mut work = Work {
            check: &check,
            tests: 0,
            pending: 0,
        };
        let layout = pass
            .run(
                Order::Area,
                Plan::Quantities,
                &mut work,
                &CancellationToken::default(),
                &Quiet,
                &mut 0,
            )
            .unwrap()
            .unwrap();
        assert!(layout.unplaced.is_empty());
        let sheets = layout.placed.iter().map(|pose| pose.board).max().unwrap() + 1;
        (work.tests, sheets, pass.boards[0].blocked.height)
    }

    #[test]
    fn scan_work_follows_sheets_and_copies_never_their_product() {
        // Without a remembered cursor every copy would rescan the filled part
        // of its sheet: hundreds of rows for each of hundreds of copies.
        let (few, _, rows) = tests_for(40);
        let (many, sheets, _) = tests_for(1200);
        assert!(sheets > 1);
        let bound = 8 * (1200 + 2 * (sheets * rows) as u64);
        assert!(many <= bound, "{many} tests for 1200 copies, bound {bound}");
        assert!(
            many < few * 60,
            "{few} tests for 40 copies, {many} for 1200"
        );
    }

    #[test]
    fn a_piece_larger_than_every_sheet_is_never_drawn() {
        let mut request = ell(3);
        for point in &mut request.pieces[0].regions[0].outer {
            point.x *= 1000.0;
            point.y *= 1000.0;
        }
        let check = || Ok(());
        let pass = Pass::new(&request, Scan::Rows, cell_size(&request), &check).unwrap();
        assert!(pass.kinds[0].shapes.is_empty());
        let result = run_raster(
            &request,
            &CancellationToken::default(),
            &Quiet,
            &check,
            false,
        )
        .unwrap();
        assert!(result.placements.is_empty());
        assert_eq!(result.unplaced.len(), 3);
    }

    #[test]
    fn free_run_jumps_over_taken_cells() {
        let mut bitmap = Bitmap::new(200, 1);
        bitmap.fill(0, 3, 70);
        bitmap.fill(0, 75, 75);
        bitmap.fill(0, 140, 199);
        assert_eq!(bitmap.free_run(0, 0, 3, 199), Some(0));
        assert_eq!(bitmap.free_run(0, 0, 4, 199), Some(71));
        assert_eq!(bitmap.free_run(0, 0, 5, 199), Some(76));
        assert_eq!(bitmap.free_run(0, 77, 64, 199), None);
        assert_eq!(bitmap.free_run(0, 0, 64, 199), Some(76));
        assert_eq!(bitmap.free_run(0, 0, 65, 199), None);
        assert_eq!(bitmap.free_run(0, 0, 4, 70), None);
    }

    #[test]
    fn stamped_cells_are_hit_across_word_boundaries() {
        let mut piece = Bitmap::new(70, 2);
        piece.fill(0, 0, 69);
        piece.fill(1, 68, 69);
        let mut sheet = Bitmap::new(300, 4);
        assert!(!sheet.hits(&piece, 60, 1));
        sheet.stamp(&piece, 60, 1);
        assert!(sheet.hits(&piece, 60, 1));
        // Just beside and just below: free.
        assert!(!sheet.hits(&piece, 130, 1));
        assert!(sheet.hits(&piece, 129, 1));
        let mut dot = Bitmap::new(1, 1);
        dot.fill(0, 0, 0);
        assert!(sheet.hits(&dot, 129, 2) && sheet.hits(&dot, 128, 2));
        assert!(!sheet.hits(&dot, 127, 2) && !sheet.hits(&dot, 130, 2));
    }

    #[test]
    fn every_cell_a_shape_touches_is_drawn() {
        let raster = Raster {
            scan: Scan::Rows,
            cell: 0.5,
            reach: SAFETY_MM,
            holes: true,
        };
        let triangle = Region {
            outer: vec![
                Point { x: 1.3, y: 0.7 },
                Point { x: 17.9, y: 4.1 },
                Point { x: 6.2, y: 13.4 },
            ],
            holes: vec![vec![
                Point { x: 6.0, y: 4.0 },
                Point { x: 10.0, y: 4.5 },
                Point { x: 7.5, y: 8.0 },
            ]],
            authority: GeometryAuthority::ExactPolygon,
        };
        let mut bitmap = Bitmap::new(40, 30);
        raster
            .draw(
                &mut bitmap,
                std::iter::once(&triangle),
                [0., 0.],
                &|| Ok(()),
            )
            .unwrap();
        let set = |x: f64, y: f64| {
            let (column, row) = ((x / 0.5) as usize, (y / 0.5) as usize);
            bitmap.row(row)[column / 64] >> (column % 64) & 1 == 1
        };
        for i in 0..400 {
            for j in 0..300 {
                let point = Point {
                    x: i as f64 * 0.05 + 0.012,
                    y: j as f64 * 0.05 + 0.017,
                };
                if crate::geom::point_in_material(point, &triangle, true) {
                    assert!(set(point.x, point.y), "{point:?} is material but free");
                }
            }
        }
        // Well inside the hole and well outside the triangle stay free.
        assert!(!set(7.8, 5.5));
        assert!(!set(16.0, 10.0));
    }
}
