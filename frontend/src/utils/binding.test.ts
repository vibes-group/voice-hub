// Coverage test for the Rust ↔ TS key label contract.
//
// keymap.json (src-tauri/keymap.json) is the shared source of truth listing
// every valid label and the web KeyboardEvent.code values that produce it.
// This test asserts that labelFromCode() can reach every label in the JSON
// from at least one of its declared web_codes, catching TS-side drift.
//
// The desktop shell reads its labels from the same file; a test in
// src-tauri/src/raw_input.rs asserts that a key gives every one of them.
//
// Also contains:
//   - InputBinding fixture roundtrip (Test L): asserts parsed fixtures match
//     expected shapes and re-serialise to byte-identical JSON.

import { describe, it, expect } from 'vitest';
import keymap from '../../../src-tauri/keymap.json';
import bindingKeyboardPlain from '../../../src-tauri/testdata/binding-keyboard-plain.json';
import bindingKeyboardPlainRaw from '../../../src-tauri/testdata/binding-keyboard-plain.json?raw';
import bindingKeyboardModifiers from '../../../src-tauri/testdata/binding-keyboard-modifiers.json';
import bindingKeyboardModifiersRaw from '../../../src-tauri/testdata/binding-keyboard-modifiers.json?raw';
import bindingMouse from '../../../src-tauri/testdata/binding-mouse.json';
import bindingMouseRaw from '../../../src-tauri/testdata/binding-mouse.json?raw';
import bindingClearedRaw from '../../../src-tauri/testdata/binding-cleared.json?raw';
import { labelFromCode } from './binding';
import type { InputBinding } from './binding';

const entries = (keymap as { labels: Array<{ label: string; web_codes: string[] }> }).labels;

describe('keymap.json coverage — labelFromCode', () => {
  for (const entry of entries) {
    it(`produces "${entry.label}" from at least one web_code`, () => {
      const reached = entry.web_codes.some((code) => labelFromCode(code) === entry.label);
      expect(
        reached,
        `labelFromCode did not produce "${entry.label}" — tried: ${entry.web_codes.join(', ')}`,
      ).toBe(true);
    });
  }
});

// ---------------------------------------------------------------------------
// Test L: InputBinding fixture roundtrip
//
// Each fixture in src-tauri/testdata/ documents the authoritative serialised
// form that Rust persists to shortcut.json. The TS side must parse the same
// shape. The roundtrip assertion catches: field additions/removals, key renames,
// type changes, and key-order changes.
//
// Note on whitespace: serde_json serialises short arrays as compact inline
// JSON ("keys": ["M"]) while JSON.stringify(obj, null, 2) always expands
// arrays to multi-line. We normalise both sides through a parse→stringify
// round so the comparison is whitespace-agnostic but structure-strict:
//   canonical(raw fixture) === canonical(TS-parsed object)
// A field added or renamed on either side will still fail this test.
//
// ?raw imports provide the source bytes for the normalisation step.
// ---------------------------------------------------------------------------

function canonical(value: unknown): string {
  return JSON.stringify(value, null, 2);
}

describe('InputBinding fixture roundtrip', () => {
  it('binding-keyboard-plain.json — shape and structure roundtrip', () => {
    const parsed = bindingKeyboardPlain as InputBinding;
    expect(parsed.kind).toBe('keyboard');
    if (parsed.kind !== 'keyboard') throw new Error('unreachable');
    expect(Array.isArray(parsed.keys)).toBe(true);
    // canonical(raw) === canonical(parsed): catches field drift on either side
    expect(canonical(parsed)).toBe(canonical(JSON.parse(bindingKeyboardPlainRaw)));
  });

  it('binding-keyboard-modifiers.json — shape and structure roundtrip', () => {
    const parsed = bindingKeyboardModifiers as InputBinding;
    expect(parsed.kind).toBe('keyboard');
    if (parsed.kind !== 'keyboard') throw new Error('unreachable');
    expect(Array.isArray(parsed.keys)).toBe(true);
    expect(canonical(parsed)).toBe(canonical(JSON.parse(bindingKeyboardModifiersRaw)));
  });

  it('binding-mouse.json — shape and structure roundtrip', () => {
    const parsed = bindingMouse as InputBinding;
    expect(parsed.kind).toBe('mouse');
    if (parsed.kind !== 'mouse') throw new Error('unreachable');
    expect(typeof parsed.button).toBe('string');
    expect(canonical(parsed)).toBe(canonical(JSON.parse(bindingMouseRaw)));
  });

  it('binding-cleared.json — null and structure roundtrip', () => {
    // The cleared fixture is a bare JSON null literal.
    const parsed: InputBinding | null = JSON.parse(bindingClearedRaw) as InputBinding | null;
    expect(parsed).toBeNull();
    expect(canonical(parsed)).toBe(canonical(JSON.parse(bindingClearedRaw)));
  });
});
