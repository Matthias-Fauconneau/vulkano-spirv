//! Interface fingerprint of a SPIR-V module: FNV-1a over the words of
//! interface-relevant instructions only (extensions/imports, names,
//! entry-point interface list, type declarations, array-length constants,
//! and decorations), with result ids normalized away.
//!
//! Shader-body edits leave the fingerprint unchanged; interface edits
//! (struct members, types, decorations, entry points, array lengths)
//! change it. Normalization: id operands (identified positionally per
//! opcode, so literal words are never mistaken for ids) are replaced by a
//! token `(defining opcode, ordinal among same-opcode definitions)`, so
//! renumbering caused by unrelated body constants (e.g. naga
//! deduplicating a float literal) does not ripple into the fingerprint.
//! Array-length constants contribute their value words, not their
//! identity. A body insertion that shifts same-opcode ordinals of
//! interface-referenced definitions (e.g. a new global variable before
//! an entry-point interface variable) may cause a false "changed" —
//! safe direction: a spurious recompilation, never a missed one.
//!
//! Intended use: a build script writes this hash to `<name>.iface` in its
//! output directory with write-if-changed semantics, and the consuming
//! `vulkano_spirv::shader!` invocation tracks that file via an
//! `include_bytes!` const, so dependent crates recompile exactly when a
//! reflected shader interface changes.

use std::collections::{HashMap, HashSet};

/// Tag XORed into id tokens so they can never collide with a literal
/// (zero-extended u32) word: the tag's high bits keep tokens above 2^32.
const ID_TAG: u64 = 0xa076_1d64_78bd_642f;
/// Marker mixed for an array-length constant's result operand (its value
/// carries the meaning; its identity does not).
const LENGTH_RESULT_TAG: u64 = 0x1eaf_1234_5678_9abc;

/// Operand index (relative to the instruction's first word) of the result
/// id, for instructions whose identity matters to the interface.
fn result_index(op: u16) -> Option<usize> {
	match op {
		10 => Some(1), // OpString
		19..=37 | 39 | 40 => Some(1), // OpType* (38 OpTypeForwardPointer names its pointee, defines nothing)
		41 | 42 | 43 | 44 | 45 | 46 => Some(2), // OpConstant*: [type_id, result_id, ...]
		54 => Some(2),                  // OpFunction: [return_type, result_id, control, ...]
		59 => Some(2),                  // OpVariable: [result_type, result_id, storage, ...]
		73 => Some(1),                  // OpDecorationGroup
		_ => None,
	}
}

/// First operand index of the interface-id list in an OpEntryPoint
/// (operands: execution model, entry function id, name string words...).
fn entry_interface_start(words: &[u32], start: usize, wc: usize) -> usize {
	for j in 3..wc {
		if words.get(start + j).copied().unwrap_or(0).to_le_bytes().contains(&0) {
			return j + 1;
		}
	}
	wc
}

/// Is operand `j` (relative to the instruction's first word) an id
/// operand for `op`? Positional per opcode — literal words (widths,
/// counts, storage classes, string bytes) are never substituted.
fn is_id_operand(op: u16, j: usize, words: &[u32], start: usize, wc: usize) -> bool {
	match op {
		5 | 6 | 10 => j == 1, // OpName / OpMemberName target, OpString result
		15 => j == 2 || j >= entry_interface_start(words, start, wc),
		19..=22 | 26 | 31 | 34..=38 | 39 | 40 => j == 1,
		23 | 24 | 25 | 27 | 29 => j == 1 || j == 2,
		28 => j == 1 || j == 2, // length operand (j == 3) hashes by value instead
		30 | 33 => j >= 1,
		32 => j == 1 || j == 3,
		41 | 42 | 43 | 46 => j == 1 || j == 2,
		71 | 72 | 73 => j == 1,
		74 => j >= 1,
		75 => j == 1 || (j >= 2 && (j - 2) % 2 == 0),
		_ => false,
	}
}

pub fn iface_fingerprint(words: &[u32]) -> u64 {
	// Parse instruction stream: (opcode, start word index, word count).
	let mut instrs: Vec<(u16, usize, usize)> = Vec::new();
	let mut i = 5; // skip the 5-word header
	while i < words.len() {
		let wc = (words[i] >> 16) as usize;
		if wc == 0 {
			break;
		}
		instrs.push(((words[i] & 0xffff) as u16, i, wc));
		i += wc;
	}
	let word = |idx: usize| words.get(idx).copied().unwrap_or(0);

	// Definition tokens and array-length constant values.
	let mut tokens: HashMap<u32, u64> = HashMap::new();
	let mut counts: HashMap<u16, u64> = HashMap::new();
	let mut length_values: HashMap<u32, Vec<u32>> = HashMap::new(); // const id -> value words
	let mut length_ids: HashSet<u32> = HashSet::new();
	for &(op, start, _wc) in &instrs {
		if op == 28 {
			// OpTypeArray: [result, element type, length constant id]
			length_ids.insert(word(start + 3));
		}
		if let Some(ri) = result_index(op) {
			let id = word(start + ri);
			let ordinal = counts.entry(op).or_insert(0);
			tokens.insert(id, ((op as u64) << 32) | *ordinal);
			*ordinal += 1;
		}
	}
	for &(op, start, wc) in &instrs {
		if op == 43 {
			let id = word(start + 2);
			if length_ids.contains(&id) {
				length_values.insert(id, (start + 3..start + wc).map(|j| word(j)).collect());
			}
		}
	}

	let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
	let mut mix = |w: u64| {
		hash ^= w;
		hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
	};
	for &(op, start, wc) in &instrs {
		let is_length_const = op == 43 && length_values.contains_key(&word(start + 2));
		let relevant = matches!(op, 1 | 2 | 5 | 6 | 10 | 15 | 71 | 72 | 73 | 74 | 75) || (19..=41).contains(&op) || op == 46 || is_length_const;
		if !relevant {
			continue;
		}
		mix(op as u64);
		for j in 1..wc {
			let w = word(start + j);
			if op == 43 && is_length_const {
				match j {
					1 => mix(tokens.get(&w).copied().unwrap_or(0) ^ ID_TAG),
					2 => mix(LENGTH_RESULT_TAG),
					_ => mix(w as u64), // value words raw
				}
				continue;
			}
			if op == 28 && j == 3 {
				// Array length: hash the constant's value, not its identity.
				for &v in length_values.get(&w).map(Vec::as_slice).unwrap_or(&[]) {
					mix(v as u64);
				}
				continue;
			}
			if is_id_operand(op, j, words, start, wc) {
				mix(tokens.get(&w).copied().unwrap_or(0) ^ ID_TAG);
			} else {
				mix(w as u64);
			}
		}
	}
	hash
}

#[cfg(test)]
mod tests {
	use super::iface_fingerprint;

	fn module(instrs: &[(u16, &[u32])]) -> Vec<u32> {
		let mut w = vec![0x0723_0203, 0x0001_0600, 0, 0, 0];
		for &(op, ops) in instrs {
			w.push((((ops.len() + 1) as u32) << 16) | op as u32);
			w.extend_from_slice(ops);
		}
		w
	}

	/// Base module with ids offset by `id_start`; an unrelated body
	/// constant is inserted when `extra_const`.
	fn sample(id_start: u32, int_width: u32, array_len: u32, extra_const: bool) -> Vec<u32> {
		let s = id_start;
		let mut instrs: Vec<(u16, Vec<u32>)> = Vec::new();
		if extra_const {
			instrs.push((43, vec![s + 20, s + 21, 0x3f80_0000])); // OpConstant float 1.0 (body)
		}
		instrs.push((19, vec![s + 1])); // OpTypeVoid
		instrs.push((21, vec![s + 2, int_width, 0])); // OpTypeInt
		instrs.push((23, vec![s + 3, s + 2, 4])); // OpTypeVector vec4<int>
		instrs.push((43, vec![s + 2, s + 4, array_len])); // OpConstant length
		instrs.push((28, vec![s + 5, s + 3, s + 4])); // OpTypeArray
		instrs.push((30, vec![s + 6, s + 5, s + 1])); // OpTypeStruct
		instrs.push((32, vec![s + 7, 12, s + 6])); // OpTypePointer Uniform
		instrs.push((59, vec![s + 7, s + 8, 12])); // OpVariable
		instrs.push((54, vec![s + 1, s + 9, 0, s + 1])); // OpFunction
		instrs.push((15, vec![0, s + 9, 0x6e69_616d, 0, s + 8])); // OpEntryPoint "main" [var]
		instrs.push((5, vec![s + 8, 0x6d75_6e69, 0])); // OpName "uni\0"
		let refs: Vec<(u16, &[u32])> = instrs.iter().map(|(op, ops)| (*op, ops.as_slice())).collect();
		module(&refs)
	}

	#[test]
	fn stable_under_renumbering_and_body_const_insertion() {
		let a = sample(0, 32, 16, false);
		let b = sample(100, 32, 16, true);
		assert_eq!(iface_fingerprint(&a), iface_fingerprint(&b));
	}

	#[test]
	fn changes_on_type_edit() {
		let a = sample(0, 32, 16, false);
		let b = sample(0, 64, 16, false);
		assert_ne!(iface_fingerprint(&a), iface_fingerprint(&b));
	}

	#[test]
	fn changes_on_array_length_edit() {
		let a = sample(0, 32, 16, false);
		let b = sample(0, 32, 32, false);
		assert_ne!(iface_fingerprint(&a), iface_fingerprint(&b));
	}
}
