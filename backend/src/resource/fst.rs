//! 面向只读域名集合的零依赖最小化有限状态自动机（Minimal DAFSA / FST）。
//!
//! 采用 Daciuk 增量最小化算法配合固定容量 4 路组相联注册表（固定约 256 KiB 堆内存），
//! 将有序去重域名流一次性编译为紧凑字节缓冲：公共前缀与公共后缀自动合并，查询为
//! `O(域名长度)` 且零堆分配，序列化落盘几乎零开销，并支持解码后完整结构与无环校验。

use std::cmp::Ordering;

/// 注册表桶数量（2 的幂）；4 路组相联共 65,536 槽，仅占 256 KiB 固定内存。
const REGISTRY_BUCKETS: usize = 16_384;
const REGISTRY_WAYS: usize = 4;
const EMPTY_SLOT: u32 = u32::MAX;

/// 规范化终止叶节点固定位于偏移 0：`is_final = true`，无出边。
const LEAF_HEADER: u8 = 0x80;
const FLAG_FINAL: u8 = 0x80;
const FLAG_SINGLE: u8 = 0x40;
const SINGLE_MAX_INLINE_DELTA: u32 = 62;
const SINGLE_VARINT_CODE: u8 = 63;

/// 冻结后的只读最小化有限状态自动机域名集合。
#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) struct FstDomainSet {
    bytes: Box<[u8]>,
    root: u32,
    len: usize,
}

impl std::fmt::Debug for FstDomainSet {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FstDomainSet")
            .field("len", &self.len)
            .field("byte_len", &self.bytes.len())
            .field("root", &self.root)
            .finish()
    }
}

impl FstDomainSet {
    /// 从严格升序且去重的字节切片迭代器构造最小化 DAFSA。
    ///
    /// 调用方必须保证输入按字典序严格递增；若构造体积超过 `u32::MAX` 返回 `None`。
    pub(crate) fn from_sorted_iter<'a>(items: impl IntoIterator<Item = &'a [u8]>) -> Option<Self> {
        let mut builder = FstBuilder::new();
        for item in items {
            builder.insert(item)?;
        }
        builder.finish()
    }

    /// 从磁盘缓存还原原始字节并执行严格结构与无环校验，拒绝损坏或越界数据。
    pub(crate) fn from_validated_parts(bytes: Box<[u8]>, root: u32, len: usize) -> Option<Self> {
        let candidate = Self { bytes, root, len };
        candidate.validate().then_some(candidate)
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn raw_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) const fn root(&self) -> u32 {
        self.root
    }

    pub(crate) fn heap_bytes(&self) -> u64 {
        self.bytes.len() as u64
    }

    /// `O(needle.len())` 零分配成员判定。
    pub(crate) fn contains(&self, needle: &str) -> bool {
        if self.bytes.is_empty() {
            return false;
        }
        let mut addr = self.root as usize;
        for &target in needle.as_bytes() {
            let Some(next) = step_transition(&self.bytes, addr, target) else {
                return false;
            };
            addr = next;
        }
        (self.bytes[addr] & FLAG_FINAL) != 0
    }

    /// 线性扫描全部节点边界，校验编码合法性、边标签严格递增以及所有跳转严格指向更小合法偏移。
    ///
    /// 由于每条边严格满足 `target < node_addr`，合法 FST 天然无环且运行时不可能越界。
    fn validate(&self) -> bool {
        if self.len == 0 {
            return self.bytes.is_empty() && self.root == 0;
        }
        if self.bytes.is_empty() || self.bytes[0] != LEAF_HEADER {
            return false;
        }
        // 使用位图记录合法节点起始偏移，确保每条转移和 root 都精确落在节点边界上。
        let n = self.bytes.len();
        let mut valid_starts = vec![0_u8; n.div_ceil(8)];
        let mut pos = 0_usize;
        while pos < n {
            valid_starts[pos >> 3] |= 1_u8 << (pos & 7);
            let header = self.bytes[pos];
            if (header & FLAG_SINGLE) != 0 {
                let code = header & 0x3F;
                if pos + 2 > n {
                    return false;
                }
                let (delta, next_pos) = if code == 0 {
                    return false;
                } else if code <= SINGLE_MAX_INLINE_DELTA as u8 {
                    (u32::from(code), pos + 2)
                } else {
                    let Some((delta, consumed)) = decode_varint(&self.bytes[pos + 2..]) else {
                        return false;
                    };
                    if delta == 0 {
                        return false;
                    }
                    (delta, pos + 2 + consumed)
                };
                let Some(target) = pos.checked_sub(delta as usize) else {
                    return false;
                };
                if (valid_starts[target >> 3] & (1_u8 << (target & 7))) == 0 {
                    return false;
                }
                pos = next_pos;
            } else {
                let count_nibble = header & 0x0F;
                if count_nibble == 0 {
                    if (header & 0x30) != 0 {
                        return false;
                    }
                    pos += 1;
                    continue;
                }
                let width = (((header >> 4) & 0x03) as usize) + 1;
                let (count, labels_start) = if count_nibble < 15 {
                    (count_nibble as usize, pos + 1)
                } else {
                    if pos + 2 > n {
                        return false;
                    }
                    (self.bytes[pos + 1] as usize + 1, pos + 2)
                };
                if count < 2 {
                    return false;
                }
                let deltas_start = labels_start + count;
                let Some(node_end) = count
                    .checked_mul(width)
                    .and_then(|span| deltas_start.checked_add(span))
                else {
                    return false;
                };
                if node_end > n {
                    return false;
                }
                let labels = &self.bytes[labels_start..deltas_start];
                for pair in labels.windows(2) {
                    if pair[0] >= pair[1] {
                        return false;
                    }
                }
                for idx in 0..count {
                    let delta = read_le_uint(&self.bytes[deltas_start + idx * width..], width);
                    if delta == 0 {
                        return false;
                    }
                    let Some(target) = pos.checked_sub(delta as usize) else {
                        return false;
                    };
                    if (valid_starts[target >> 3] & (1_u8 << (target & 7))) == 0 {
                        return false;
                    }
                }
                pos = node_end;
            }
        }
        let root = self.root as usize;
        root < n && (valid_starts[root >> 3] & (1_u8 << (root & 7))) != 0
    }
}

#[derive(Default)]
struct BuilderNode {
    is_final: bool,
    transitions: Vec<(u8, u32)>,
}

struct FstBuilder {
    bytes: Vec<u8>,
    /// 4 路组相联去重表：仅存节点在 `bytes` 中的 `u32` 偏移，编译期内存严格有界。
    registry: Vec<[u32; REGISTRY_WAYS]>,
    stack: Vec<BuilderNode>,
    prev_key: Vec<u8>,
    len: usize,
}

impl FstBuilder {
    fn new() -> Self {
        let mut bytes = Vec::with_capacity(64);
        bytes.push(LEAF_HEADER);
        Self {
            bytes,
            registry: vec![[EMPTY_SLOT; REGISTRY_WAYS]; REGISTRY_BUCKETS],
            stack: vec![BuilderNode::default()],
            prev_key: Vec::new(),
            len: 0,
        }
    }

    fn insert(&mut self, key: &[u8]) -> Option<()> {
        let common = self
            .prev_key
            .iter()
            .zip(key.iter())
            .take_while(|(a, b)| a == b)
            .count();

        // 若输入非严格递增，直接拒绝以维持构造不变量。
        if self.len > 0 {
            let prev_tail = &self.prev_key[common..];
            let next_tail = &key[common..];
            if prev_tail.cmp(next_tail) != Ordering::Less {
                return None;
            }
        }

        // 自底向上冻结与新 key 不再共享的旧后缀节点。
        for depth in (common + 1..=self.prev_key.len()).rev() {
            let node = self.stack.pop()?;
            let child_addr = self.compile_node(&node)?;
            let label = self.prev_key[depth - 1];
            self.stack.last_mut()?.transitions.push((label, child_addr));
        }

        for _ in common..key.len() {
            self.stack.push(BuilderNode::default());
        }
        self.stack.last_mut()?.is_final = true;
        self.prev_key.clear();
        self.prev_key.extend_from_slice(key);
        self.len += 1;
        Some(())
    }

    fn finish(mut self) -> Option<FstDomainSet> {
        if self.len == 0 {
            return Some(FstDomainSet::default());
        }
        for depth in (1..=self.prev_key.len()).rev() {
            let node = self.stack.pop()?;
            let child_addr = self.compile_node(&node)?;
            let label = self.prev_key[depth - 1];
            self.stack.last_mut()?.transitions.push((label, child_addr));
        }
        let root_node = self.stack.pop()?;
        let root = self.compile_node(&root_node)?;
        Some(FstDomainSet {
            bytes: self.bytes.into_boxed_slice(),
            root,
            len: self.len,
        })
    }

    fn compile_node(&mut self, node: &BuilderNode) -> Option<u32> {
        if node.transitions.is_empty() {
            return node.is_final.then_some(0);
        }

        let bucket_idx =
            (hash_node(node.is_final, &node.transitions) as usize) & (REGISTRY_BUCKETS - 1);
        let bucket = self.registry[bucket_idx];
        for cand in bucket {
            if cand == EMPTY_SLOT {
                break;
            }
            if node_equals_encoded(&self.bytes, cand as usize, node.is_final, &node.transitions) {
                return Some(cand);
            }
        }

        let addr = u32::try_from(self.bytes.len()).ok()?;
        let final_bit = if node.is_final { FLAG_FINAL } else { 0 };
        if node.transitions.len() == 1 {
            let (label, target) = node.transitions[0];
            let delta = addr.checked_sub(target)?;
            if delta == 0 {
                return None;
            }
            if delta <= SINGLE_MAX_INLINE_DELTA {
                self.bytes.push(final_bit | FLAG_SINGLE | (delta as u8));
                self.bytes.push(label);
            } else {
                self.bytes
                    .push(final_bit | FLAG_SINGLE | SINGLE_VARINT_CODE);
                self.bytes.push(label);
                encode_varint(delta, &mut self.bytes);
            }
        } else {
            let count = node.transitions.len();
            if count > 256 {
                return None;
            }
            let max_delta = node
                .transitions
                .iter()
                .map(|&(_, target)| addr.checked_sub(target))
                .try_fold(0_u32, |acc, delta| delta.map(|d| acc.max(d)))?;
            let (width_code, width): (u8, usize) = if max_delta <= 0xFF {
                (0, 1)
            } else if max_delta <= 0xFFFF {
                (1, 2)
            } else if max_delta <= 0xFF_FFFF {
                (2, 3)
            } else {
                (3, 4)
            };
            let count_nibble = if count <= 14 { count as u8 } else { 15 };
            self.bytes
                .push(final_bit | (width_code << 4) | count_nibble);
            if count_nibble == 15 {
                self.bytes.push((count - 1) as u8);
            }
            for &(label, _) in &node.transitions {
                self.bytes.push(label);
            }
            for &(_, target) in &node.transitions {
                let delta = addr - target;
                write_le_uint(delta, width, &mut self.bytes);
            }
        }

        // 将新节点插入桶首并淘汰最老槽位，保持热点状态高复用率。
        let slot = &mut self.registry[bucket_idx];
        slot.rotate_right(1);
        slot[0] = addr;
        Some(addr)
    }
}

fn step_transition(bytes: &[u8], addr: usize, target: u8) -> Option<usize> {
    let header = bytes[addr];
    if (header & FLAG_SINGLE) != 0 {
        if bytes[addr + 1] != target {
            return None;
        }
        let code = header & 0x3F;
        let delta = if code <= SINGLE_MAX_INLINE_DELTA as u8 {
            u32::from(code)
        } else {
            decode_varint(&bytes[addr + 2..])?.0
        };
        return Some(addr - delta as usize);
    }

    let count_nibble = header & 0x0F;
    if count_nibble == 0 {
        return None;
    }
    let width = (((header >> 4) & 0x03) as usize) + 1;
    let (count, labels_start) = if count_nibble < 15 {
        (count_nibble as usize, addr + 1)
    } else {
        (bytes[addr + 1] as usize + 1, addr + 2)
    };
    let labels = &bytes[labels_start..labels_start + count];
    let idx = if count <= 8 {
        labels.iter().position(|&label| label == target)?
    } else {
        labels.binary_search(&target).ok()?
    };
    let delta_offset = labels_start + count + idx * width;
    let delta = read_le_uint(&bytes[delta_offset..], width);
    Some(addr - delta as usize)
}

fn node_equals_encoded(
    bytes: &[u8],
    addr: usize,
    is_final: bool,
    transitions: &[(u8, u32)],
) -> bool {
    let header = bytes[addr];
    if ((header & FLAG_FINAL) != 0) != is_final {
        return false;
    }
    if (header & FLAG_SINGLE) != 0 {
        if transitions.len() != 1 || bytes[addr + 1] != transitions[0].0 {
            return false;
        }
        let code = header & 0x3F;
        let delta = if code <= SINGLE_MAX_INLINE_DELTA as u8 {
            u32::from(code)
        } else {
            let Some((delta, _)) = decode_varint(&bytes[addr + 2..]) else {
                return false;
            };
            delta
        };
        return (addr as u32).saturating_sub(delta) == transitions[0].1;
    }

    let count_nibble = header & 0x0F;
    if count_nibble == 0 {
        return transitions.is_empty();
    }
    let width = (((header >> 4) & 0x03) as usize) + 1;
    let (count, labels_start) = if count_nibble < 15 {
        (count_nibble as usize, addr + 1)
    } else {
        (bytes[addr + 1] as usize + 1, addr + 2)
    };
    if count != transitions.len() {
        return false;
    }
    let deltas_start = labels_start + count;
    for (idx, &(label, target)) in transitions.iter().enumerate() {
        if bytes[labels_start + idx] != label {
            return false;
        }
        let delta = read_le_uint(&bytes[deltas_start + idx * width..], width);
        if (addr as u32).saturating_sub(delta) != target {
            return false;
        }
    }
    true
}

fn hash_node(is_final: bool, transitions: &[(u8, u32)]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mix = |h: &mut u64, value: u64| {
        *h ^= value;
        *h = h.wrapping_mul(0x100000001b3);
    };
    mix(&mut hash, u64::from(is_final));
    mix(&mut hash, transitions.len() as u64);
    for &(label, target) in transitions {
        mix(&mut hash, (u64::from(target) << 8) | u64::from(label));
    }
    hash
}

fn encode_varint(mut value: u32, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push(((value as u8) & 0x7F) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn decode_varint(bytes: &[u8]) -> Option<(u32, usize)> {
    let mut result = 0_u32;
    let mut shift = 0_u32;
    for (idx, &byte) in bytes.iter().take(5).enumerate() {
        let low = u32::from(byte & 0x7F);
        if shift == 28 && low > 0x0F {
            return None;
        }
        result |= low << shift;
        if (byte & 0x80) == 0 {
            return Some((result, idx + 1));
        }
        shift += 7;
    }
    None
}

fn write_le_uint(value: u32, width: usize, out: &mut Vec<u8>) {
    let le = value.to_le_bytes();
    out.extend_from_slice(&le[..width]);
}

fn read_le_uint(bytes: &[u8], width: usize) -> u32 {
    let mut buf = [0_u8; 4];
    buf[..width].copy_from_slice(&bytes[..width]);
    u32::from_le_bytes(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn empty_and_single_sets_work_and_validate() {
        let empty = FstDomainSet::from_sorted_iter(std::iter::empty()).unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
        assert!(!empty.contains("example.com"));
        assert!(empty.validate());

        let single = FstDomainSet::from_sorted_iter([b"example.com".as_slice()]).unwrap();
        assert_eq!(single.len(), 1);
        assert!(single.contains("example.com"));
        assert!(!single.contains("example.co"));
        assert!(!single.contains("example.com.cn"));
        assert!(!single.contains("a.example.com"));
        assert!(single.validate());
    }

    #[test]
    fn shares_prefixes_and_suffixes_with_exact_membership_equivalence() {
        let mut expected = BTreeSet::new();
        for tld in ["com", "cn", "net", "org", "io", "co.uk"] {
            for mid in 0..80 {
                expected.insert(format!("svc-{mid:03}.{tld}"));
                expected.insert(format!("api.svc-{mid:03}.{tld}"));
                expected.insert(format!("cdn.svc-{mid:03}.{tld}"));
                expected.insert(format!("edge.v2.svc-{mid:03}.{tld}"));
            }
        }
        // 包含互为前缀的域名以及超过 15 个分支的同前缀扇出节点。
        for ch in 'a'..='z' {
            expected.insert(format!("{ch}.fanout.example.com"));
        }
        expected.insert("fanout.example.com".to_owned());
        expected.insert("example.com".to_owned());

        let raw_bytes_total: usize = expected.iter().map(String::len).sum();
        let fst = FstDomainSet::from_sorted_iter(expected.iter().map(String::as_bytes)).unwrap();
        assert_eq!(fst.len(), expected.len());
        assert!(fst.validate());

        for domain in &expected {
            assert!(fst.contains(domain), "missing {domain}");
            assert!(!fst.contains(&format!("{domain}.missing")));
            assert!(!fst.contains(&format!("x-{domain}")));
        }
        assert!(!fst.contains(""));
        assert!(!fst.contains("com"));
        assert!(!fst.contains("svc-999.com"));

        // 共享前后缀后，FST 字节数应显著小于原始纯文本总字节数。
        assert!(
            (fst.heap_bytes() as usize) * 2 < raw_bytes_total,
            "expected >50% compression, got {} vs raw {}",
            fst.heap_bytes(),
            raw_bytes_total
        );

        let restored = FstDomainSet::from_validated_parts(
            fst.raw_bytes().to_vec().into_boxed_slice(),
            fst.root(),
            fst.len(),
        )
        .expect("valid serialized FST must restore");
        assert_eq!(restored, fst);
    }

    #[test]
    fn rejects_unsorted_inputs_and_corrupted_serialized_bytes() {
        assert!(
            FstDomainSet::from_sorted_iter([b"b.com".as_slice(), b"a.com".as_slice()]).is_none()
        );
        assert!(
            FstDomainSet::from_sorted_iter([b"a.com".as_slice(), b"a.com".as_slice()]).is_none()
        );

        let fst = FstDomainSet::from_sorted_iter([
            b"a.example.com".as_slice(),
            b"b.example.com".as_slice(),
        ])
        .unwrap();
        let mut truncated = fst.raw_bytes().to_vec();
        truncated.pop();
        assert!(
            FstDomainSet::from_validated_parts(truncated.into_boxed_slice(), fst.root(), fst.len())
                .is_none()
        );

        // 非法 root 偏移必须被拒绝。
        assert!(
            FstDomainSet::from_validated_parts(
                fst.raw_bytes().to_vec().into_boxed_slice(),
                fst.raw_bytes().len() as u32,
                fst.len()
            )
            .is_none()
        );
    }
}
