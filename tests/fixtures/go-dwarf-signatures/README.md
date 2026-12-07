# Go DWARF signature fixture

`python3 build.py` uses GNU as/ld/objcopy to build the two committed amd64 ELF
images. Their authored instruction sequences follow Go's internal register ABI;
the DWARF and inline Go build-info marker are synthetic. `compressed` has the
same metadata as `uncompressed`, encoded as ELF zlib debug sections.

The function and type compilation units use absolute type references, Go kind
attributes, input/result flags and entry register locations. Twelve contracts
cover integer widths, bool, independent float/integer register banks, scalar
pointers, a pointer to a flat two-field record, caller propagation, void returns,
result-only functions and a concrete abstract-origin instance. Twelve controls
cover a wrong input register, a missing result-role flag, multiple results,
compiler trampolines, a closure suffix, broken type references, oversized scalars
a producer without register-ABI evidence, wrong result locations, stack inputs
and integer/float register overflow.

The string wrappers use kind-24 descriptors and ordered DWARF pieces for the
data and length registers. They cover raw header bits, a byte loop, a shifted
ABI pair, an ordinary call, and a bounds branch. Their controls use the same
machine bodies with separate scalar formals, a kind-25 record, short or reversed
pieces, and a colliding parameter name. Two-input cases add a second complete pair, including a
direct forwarder and mixed integer and float arguments. Malformed second
locations, a kind-25 second formal, collisions with the second pair's word names
and three string formals keep the original inferred prototype.
Five functions after `runtime.panicIndex` carry no DWARF: `handOn` moves its
third and fourth registers into `stringBits`'s pair and `handOnCaller` forwards
all four to it, `stash` hands its data word to `stringLen` and then to
`keepPointer`, which stores it, and `keepFirst` reads one byte. The declared
`dataOnly` after them passes only its string's data word to `keepFirst`.
`lenLow`, `lenHigh` and `dataByte` read the low half of the length, its high
half and the low byte of the data pointer, and `straddle` spills both words
and reloads the eight bytes that span them. `emptyAt`, with no DWARF, passes
`stringLen` a zero length over `main.state`'s address. After it, `writeBarrier`
(no DWARF, a bare `ret`) stands in for the runtime's write-barrier helper.
`barrierStore`, with no DWARF, hands its two words to `stringLen` and then
stores the data word through the slot left in `r11`, the declared
`ownBarrier` stores its own string's data word there, and `emptyBarrier`, with
no DWARF, does the same after handing `stringLen` a zero length over it.
`sliceCopy`, with no DWARF, is Go's code for loading element `i` of a slice of
pointers, storing it in element `i+1` and handing `stringLen` a zero length over
it, with `indexPanic` (a bare `ud2`) as the bounds panic. Their bytes follow
every earlier function's, so those keep their addresses.

`verify_godwarfsig.rs` compares compressed and uncompressed recoveries, checks
rejected contracts against the disabled option, and compiles/executes eleven
supported Go bodies without prototype assertions. The record-pointer body is
checked separately because the current Go printer retains `main.point` in a
same-package type reference. The same tests build the native Go fixture from
`../go-output/output.go` and execute fourteen recovered functions.
