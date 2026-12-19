# Test headers

Every test states why it exists, in a `///` comment with fixed fields. A reader learns from it
alone what rule the test enforces, where the rule comes from, what the test does, and what
breakage it detects. `tools/check_test_headers.py` checks the format; CI runs it. statecharts-py
uses the same format and the same script (its `TESTING.md` has more examples).

## Format

```rust
/// Rule: W3C SCXML 3.7. Entering a <final> child of a compound state MUST raise
///   done.state.<that state>.
/// Given: outer with children work and final fin; complete moves work to fin, and
///   done.state.outer goes to after.
/// When: complete is sent.
/// Then: done.state.outer is raised, and the session is in after.
/// Kind: standard
/// Catches: done.state not raised, or raised with another state's id.
#[test]
fn done_state_reaches_the_parent() { ... }
```

| Field | Content |
|---|---|
| Rule | The source of the rule, then the rule as a prescription (see "Wording") |
| Given | The starting state: the chart, the data, the clock, the store |
| When | One action: the event sent, the call made, the time advanced |
| Then | What is observed after it, as concrete values |
| Kind | One of `standard`, `project`, `regression`, `tooling` (below) |
| Catches | The defect in the code that makes this test fail |

Fields come in this order, each on its own line; a field continues on lines indented under it.
A test made for each store by `on_each!` has its header on the generic function it names.

### Kind

| Kind | The rule comes from | Rule cites |
|---|---|---|
| `standard` | The W3C SCXML recommendation (2015-09-01), or ECMAScript for the data model | the section, e.g. `W3C SCXML 6.2.4`, or `ECMA-262` and the operation |
| `project` | A choice of this crate where the standard is silent or leaves latitude: the Rust API, stores, limits, the expression subset | the doc that records it: a section of `README.md`, or the module or item docs in `src/` |
| `regression` | A bug that was found and fixed | the issue or PR, e.g. `#5` |
| `tooling` | The test harness and the tools in `tools/` | the script it guards |

### Catches

`Catches` names the defect that makes the test fail, in words: "done.state raised for every
ancestor", not "the test fails". It is the test's reason to exist. A control arm (`control_…`)
passes before and after the fix that its prove arm (`prove_…`) checks; its Catches line says what
it guards that the fix must keep.

cargo-mutants reports which planted bugs no test catches, not which test catches which. So when a
Catches line is in doubt, plant that defect by hand and see the test fail.

## Wording

The Rule line prescribes; Given, When and Then describe. Keep the two apart.

- **Rule** uses the keywords of [BCP 14](https://www.rfc-editor.org/info/bcp14) (RFC 2119,
  RFC 8174) in capitals: MUST, MUST NOT, SHOULD, SHOULD NOT, MAY.
- **Given, When, Then** are in the present tense, with concrete values: state ids, event names,
  numbers, the exact error.
- **When** holds one action. A test that needs two actions to show one rule puts the first in
  Given.
- **Then** names everything the test asserts, and nothing it does not.

The check rejects these words in a header: *correctly*, *properly*, *as expected*, *works* and
*handles* (as verbs), *appropriate*, *should* in lower case, *etc.*, *various*. Say what the result
is instead.
