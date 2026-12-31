//! A QR code encoder for what pairing needs: bytes, error correction level L.

const CHECK_LENGTH: [u8; 40] = [
    7, 10, 15, 20, 26, 18, 20, 24, 30, 18, 20, 24, 26, 30, 22, 24, 28, 30, 28, 28, 28, 28, 30, 30, 26, 28, 30, 30, 30,
    30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
];
const BLOCKS: [u8; 40] = [
    1, 1, 1, 1, 1, 2, 2, 2, 2, 4, 4, 4, 4, 4, 6, 6, 6, 6, 7, 8, 8, 9, 9, 10, 12, 12, 12, 13, 14, 15, 16, 17, 18, 19,
    19, 20, 21, 22, 24, 25,
];

fn modules(version: usize) -> usize {
    let mut count = (16 * version + 128) * version + 64;
    if version >= 2 {
        let marks = version / 7 + 2;
        count -= (25 * marks - 10) * marks - 55;
        if version >= 7 {
            count -= 36;
        }
    }
    count
}

fn times(left: u8, right: u8) -> u8 {
    let mut product = 0u8;
    for bit in (0..8).rev() {
        product = (product << 1) ^ ((product >> 7) * 0x1d);
        product ^= ((right >> bit) & 1) * left;
    }
    product
}

fn check(data: &[u8], length: usize) -> Vec<u8> {
    let mut divisor = vec![0; length];
    divisor[length - 1] = 1;
    let mut root = 1;
    for _ in 0..length {
        for index in 0..length {
            divisor[index] = times(divisor[index], root);
            if index + 1 < length {
                divisor[index] ^= divisor[index + 1];
            }
        }
        root = times(root, 2);
    }
    let mut rest = vec![0; length];
    for byte in data {
        let factor = byte ^ rest.remove(0);
        rest.push(0);
        for (left, right) in rest.iter_mut().zip(&divisor) {
            *left ^= times(*right, factor);
        }
    }
    rest
}

fn codewords(data: &[u8], version: usize) -> Vec<u8> {
    let (check_length, blocks) = (usize::from(CHECK_LENGTH[version - 1]), usize::from(BLOCKS[version - 1]));
    let total = modules(version) / 8;
    let capacity = total - check_length * blocks;
    let mut bits: Vec<bool> = Vec::with_capacity(capacity * 8);
    let mut push = |value: usize, length: usize| bits.extend((0..length).rev().map(|bit| value >> bit & 1 == 1));
    push(4, 4);
    push(data.len(), if version < 10 { 8 } else { 16 });
    data.iter().for_each(|byte| push((*byte).into(), 8));
    push(0, 4);
    bits.truncate(capacity * 8);
    let mut words: Vec<u8> = bits
        .chunks(8)
        .map(|byte| byte.iter().enumerate().fold(0, |all, (at, bit)| all | u8::from(*bit) << (7 - at)))
        .collect();
    let mut pad = [0xec, 0x11].into_iter().cycle();
    while words.len() < capacity {
        words.extend(pad.next());
    }
    let short = capacity / blocks;
    let long_blocks = capacity % blocks;
    let mut parts = Vec::with_capacity(blocks);
    let mut rest = &words[..];
    for block in 0..blocks {
        let (part, after) = rest.split_at(short + usize::from(block >= blocks - long_blocks));
        parts.push((part, check(part, check_length)));
        rest = after;
    }
    let mut result = Vec::with_capacity(total);
    for index in 0..=short {
        result.extend(parts.iter().filter_map(|(part, _)| part.get(index)));
    }
    for index in 0..check_length {
        result.extend(parts.iter().map(|(_, check)| check[index]));
    }
    result
}

struct Grid {
    side: usize,
    dark: Vec<bool>,
    fixed: Vec<bool>,
}

impl Grid {
    fn set(&mut self, x: usize, y: usize, dark: bool) {
        self.dark[y * self.side + x] = dark;
        self.fixed[y * self.side + x] = true;
    }

    fn at(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.side + x]
    }

    fn format(&mut self, mask: usize) {
        let data = 0b01 << 3 | mask;
        let mut rest = data;
        for _ in 0..10 {
            rest = (rest << 1) ^ ((rest >> 9) * 0x537);
        }
        let bits = (data << 10 | rest) ^ 0x5412;
        let bit = |at: usize| bits >> at & 1 == 1;
        let side = self.side;
        for at in 0..6 {
            self.set(8, at, bit(at));
        }
        self.set(8, 7, bit(6));
        self.set(8, 8, bit(7));
        self.set(7, 8, bit(8));
        for at in 9..15 {
            self.set(14 - at, 8, bit(at));
        }
        for at in 0..8 {
            self.set(side - 1 - at, 8, bit(at));
        }
        for at in 8..15 {
            self.set(8, side - 15 + at, bit(at));
        }
        self.set(8, side - 8, true);
    }

    fn marks(&mut self, version: usize) {
        let side = self.side;
        for at in 0..side {
            self.set(6, at, at % 2 == 0);
            self.set(at, 6, at % 2 == 0);
        }
        for (cx, cy) in [(3, 3), (side as isize - 4, 3), (3, side as isize - 4)] {
            for dy in -4isize..=4 {
                for dx in -4isize..=4 {
                    let (x, y) = (cx + dx, cy + dy);
                    if (0..side as isize).contains(&x) && (0..side as isize).contains(&y) {
                        let ring = dx.abs().max(dy.abs());
                        self.set(x as usize, y as usize, ring != 2 && ring != 4);
                    }
                }
            }
        }
        if version >= 2 {
            let count = version / 7 + 2;
            let step = (version * 8 + count * 3 + 5) / (count * 4 - 4) * 2;
            let mut places: Vec<usize> = (0..count - 1).map(|at| side - 7 - at * step).collect();
            places.push(6);
            for (row, y) in places.iter().enumerate() {
                for (column, x) in places.iter().enumerate() {
                    let last = count - 1;
                    if matches!((row, column), (r, c) if (r == last && (c == last || c == 0)) || (r == 0 && c == last))
                    {
                        continue;
                    }
                    for dy in 0..5 {
                        for dx in 0..5 {
                            let ring = 2usize.abs_diff(dx).max(2usize.abs_diff(dy));
                            self.set(x + dx - 2, y + dy - 2, ring != 1);
                        }
                    }
                }
            }
        }
        self.format(0);
        if version >= 7 {
            let mut rest = version;
            for _ in 0..12 {
                rest = (rest << 1) ^ ((rest >> 11) * 0x1f25);
            }
            let bits = version << 12 | rest;
            for at in 0..18 {
                let (near, far) = (at / 3, side - 11 + at % 3);
                self.set(far, near, bits >> at & 1 == 1);
                self.set(near, far, bits >> at & 1 == 1);
            }
        }
    }

    fn fill(&mut self, words: &[u8]) {
        let side = self.side;
        let mut bit = 0;
        for pair in 0..(side - 1) / 2 {
            let mut right = side - 1 - 2 * pair;
            if right <= 6 {
                right -= 1;
            }
            for step in 0..side {
                let y = if pair % 2 == 0 { side - 1 - step } else { step };
                for x in [right, right - 1] {
                    let cell = y * side + x;
                    if !self.fixed[cell] {
                        self.dark[cell] = words.get(bit / 8).is_some_and(|word| word >> (7 - bit % 8) & 1 == 1);
                        bit += 1;
                    }
                }
            }
        }
    }

    fn mask(&mut self, mask: usize) {
        for y in 0..self.side {
            for x in 0..self.side {
                let flip = match mask {
                    0 => (x + y) % 2,
                    1 => y % 2,
                    2 => x % 3,
                    3 => (x + y) % 3,
                    4 => (x / 3 + y / 2) % 2,
                    5 => x * y % 2 + x * y % 3,
                    6 => (x * y % 2 + x * y % 3) % 2,
                    _ => ((x + y) % 2 + x * y % 3) % 2,
                } == 0;
                let cell = y * self.side + x;
                self.dark[cell] ^= flip && !self.fixed[cell];
            }
        }
    }

    fn penalty(&self) -> usize {
        let side = self.side;
        let mut total = 0;
        for across in [false, true] {
            for line in 0..side {
                let cell = |at: usize| if across { self.at(at, line) } else { self.at(line, at) };
                let mut run = 1;
                for at in 1..=side {
                    if at < side && cell(at) == cell(at - 1) {
                        run += 1;
                        continue;
                    }
                    if run >= 5 {
                        total += run - 2;
                    }
                    run = 1;
                }
                let mut window = 0u32;
                for at in 0..side {
                    window = (window << 1 | u32::from(cell(at))) & 0x7ff;
                    if at >= 10 && (window == 0b101_1101_0000 || window == 0b000_0101_1101) {
                        total += 40;
                    }
                }
            }
        }
        for y in 1..side {
            for x in 1..side {
                let dark = self.at(x, y);
                if self.at(x - 1, y) == dark && self.at(x, y - 1) == dark && self.at(x - 1, y - 1) == dark {
                    total += 3;
                }
            }
        }
        let dark = self.dark.iter().filter(|dark| **dark).count();
        total + (dark * 20).abs_diff(side * side * 10) / (side * side) * 10
    }
}

/// The code's rows as `0` and `1`, without a border.
pub fn rows(text: &str) -> Option<Vec<String>> {
    let data = text.as_bytes();
    let version = (1..=40).find(|version| {
        let capacity =
            modules(*version) / 8 - usize::from(CHECK_LENGTH[version - 1]) * usize::from(BLOCKS[version - 1]);
        data.len() + if *version < 10 { 2 } else { 3 } <= capacity
    })?;
    let side = version * 4 + 17;
    let mut grid = Grid { side, dark: vec![false; side * side], fixed: vec![false; side * side] };
    grid.marks(version);
    grid.fill(&codewords(data, version));
    let mut best = (usize::MAX, 0);
    for mask in 0..8 {
        grid.mask(mask);
        grid.format(mask);
        best = best.min((grid.penalty(), mask));
        grid.mask(mask);
    }
    grid.mask(best.1);
    grid.format(best.1);
    Some(grid.dark.chunks(side).map(|row| row.iter().map(|dark| if *dark { '1' } else { '0' }).collect()).collect())
}
