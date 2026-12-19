//! Library API tests for the radical crate as it lives in the bex workspace.
//! No network, no files outside the temp dir.

use radical::{parse_dimacs, try_parse_dimacs, Solver};

/// The example from radical/README.md.
#[test]
fn readme_example_is_sat() {
  let mut s = Solver::new();
  s.add_clause([1, 2, -3]);
  s.add_clause([-1, 3]);
  assert_eq!(s.solve(), Some(true));
  let v = |x| s.value(x) == Some(true);
  assert!(v(1) || v(2) || !v(3));
  assert!(!v(1) || v(3)); }

#[test]
fn contradiction_is_unsat() {
  let mut s = Solver::new();
  s.add_clause([1]);
  s.add_clause([-1]);
  assert_eq!(s.solve(), Some(false)); }

/// Pigeonhole: 3 pigeons, 2 holes. Var p*2+h+1 means pigeon p is in hole h.
fn php_3_2() -> Solver {
  let mut s = Solver::new();
  let v = |p: i32, h: i32| p * 2 + h + 1;
  for p in 0..3 { s.add_clause([v(p, 0), v(p, 1)]); }
  for h in 0..2 { for a in 0..3 { for b in (a + 1)..3 {
    s.add_clause([-v(a, h), -v(b, h)]); }}}
  s }

#[test]
fn pigeonhole_is_unsat() {
  assert_eq!(php_3_2().solve(), Some(false)); }

#[test]
fn pb_atleast_forces_count() {
  // at least 2 of x1..x3, and x1, x2 false: no model.
  let mut s = Solver::new();
  s.add_pb_atleast(&[1, 2, 3], &[1, 1, 1], 2);
  s.add_clause([-1]);
  s.add_clause([-2]);
  assert_eq!(s.solve(), Some(false));
  // at least 2 of x1..x3 with only x1 false: x2 and x3 must be true.
  let mut s = Solver::new();
  s.add_pb_atleast(&[1, 2, 3], &[1, 1, 1], 2);
  s.add_clause([-1]);
  assert_eq!(s.solve(), Some(true));
  assert_eq!(s.value(2), Some(true));
  assert_eq!(s.value(3), Some(true)); }

#[test]
fn xor_constraint_holds_in_model() {
  for parity in [false, true] {
    let mut s = Solver::new();
    s.add_xor(&[1, 2, 3], parity);
    s.add_clause([1]);
    s.add_clause([-2]);
    assert_eq!(s.solve(), Some(true));
    assert_eq!(s.value(3), Some(parity ^ true)); }}

#[test]
fn dimacs_round_trip_keeps_answer() {
  let text = "c comment\np cnf 3 2\n1 2 -3 0\n-1 3 0\n";
  let s = parse_dimacs(text);
  assert_eq!(s.num_vars(), 3);
  let mut out = Vec::new();
  s.dump_dimacs(&mut out).unwrap();
  let mut back = parse_dimacs(std::str::from_utf8(&out).unwrap());
  assert_eq!(back.num_vars(), 3);
  assert_eq!(back.solve(), Some(true)); }

#[test]
fn try_parse_dimacs_rejects_bad_tokens() {
  let e = try_parse_dimacs("p cnf 2 1\n1 x 0\n").err().unwrap();
  assert_eq!((e.line, e.token.as_str()), (2, "x"));
  // i32::MIN has no negation.
  let e = try_parse_dimacs("-2147483648 0\n").err().unwrap();
  assert_eq!(e.token, "-2147483648");
  // out of i32 range
  assert!(try_parse_dimacs("99999999999 0\n").is_err()); }

#[test]
fn try_parse_dimacs_enforces_header_var_count() {
  let e = try_parse_dimacs("p cnf 2 1\n1 -3 0\n").err().unwrap();
  assert_eq!((e.line, e.token.as_str()), (2, "-3"));
  // a huge literal is refused before the solver allocates for it.
  assert!(try_parse_dimacs("p cnf 1 1\n2000000000 0\n").is_err());
  // without a header, any valid literal is accepted.
  assert_eq!(try_parse_dimacs("1 -3 0\n").unwrap().num_vars(), 3);
  // the last variable allowed by the header is fine.
  assert!(try_parse_dimacs("p cnf 3 1\n-3 0\n").is_ok()); }

#[test]
#[should_panic(expected = "invalid literal in DIMACS")]
fn parse_dimacs_still_panics_on_bad_token() {
  parse_dimacs("1 x 0\n"); }

#[test]
fn conflict_limit_gives_unknown() {
  // PHP(7,6) needs many conflicts; a limit of 1 must stop the search.
  let mut s = Solver::new();
  let (np, nh) = (7, 6);
  let v = |p: i32, h: i32| p * nh + h + 1;
  for p in 0..np { s.add_clause((0..nh).map(|h| v(p, h))); }
  for h in 0..nh { for a in 0..np { for b in (a + 1)..np {
    s.add_clause([-v(a, h), -v(b, h)]); }}}
  s.set_conflict_limit(1);
  assert_eq!(s.solve(), None); }
