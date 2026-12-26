# A Carmel target for kuna

Start with raw CODE in `kuna disassemble`, `kuna raw-pcode` and `kuna decompile`.
Use one SLEIGH constructor tree for operand identity, text and p-code. Report
addresses in CODE words and lengths in bytes. Keep DATA in its own space of
16-bit words. The [four-word example](analysis.md) tests the distinction
without an object file or a toolchain.

## What to review separately

- **Issue boundaries and operands.** Select the format at the address being
  read. Check every word used in the decision, including lookahead. Test an
  odd entry both cold and after decoding its even neighbour. Verify that a
  missing neighbour cannot silently select an instruction.
- **Execution.** Check narrow and full operations, then parallel pairs with
  overlapping sources and destinations. Sample inputs before publishing
  results except where the processor forwards a value. Keep visible delayed
  effects in execution state, not in the order the decoder visits addresses.
  Test the C as well as the p-code: two assignments in the wrong order can
  look reasonable and still compute a different answer.
- **Transfers and loops.** Count complete issues. Exercise both orders of
  mixed-width slots, a slot that overwrites the branch condition, a call whose
  return skips a word, and entry into a loop body without an active loop.
- **Configurable long instructions.** A reference occupies two CODE words.
  Its operation fields come from a separate definition. Keep the reference
  printable if the definition is absent. Do not invent effects, treat missing
  data as a no-op or reuse a lift across changes to the definition.

Try existing SLEIGH mechanisms first. If the target needs a checked read that
consumes no bytes or a count of following instructions, review each extension
on its own, with a small independent language example. Keep existing byte
thresholds and ordinary specs unchanged. Arithmetic, forwarding, write
conflicts and loop priorities belong to the processor, not the generic engine.
Selecting `--target` should be sufficient. There is no new option to enable
instruction semantics.

The largest cost risk is carrying pending writes through every instruction.
Measure the p-code size and decompilation time of a loop that reads a value
early and a control loop that does not. Check that eliminating unused history
in the control does not also delete the old value in the first loop.

## Acceptance

Use self-contained inputs with expected addresses, values and control flow.
Compare the listing, execute the lifted operations, then compile and run the
printed C on the same inputs. A match at one layer does not establish the
next. Separate unsupported instructions from wrong answers. For shared engine
changes, compare affected processors on both builds and measure the cost on
the same profile. No other target should need to opt out of Carmel support.
