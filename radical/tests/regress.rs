//! Regression tests for Codex findings on bex PR #44 and their neighbor
//! cases. Each test failed (or panicked) on the turyn copy of radical.

use radical::{parse_dimacs, Solver};

fn reparse(s: &Solver) -> Solver {
  let mut out = Vec::new();
  s.dump_dimacs(&mut out).unwrap();
  parse_dimacs(std::str::from_utf8(&out).unwrap()) }

// ---- Permanent additions after a SAT solve (finding 1) --------------------
//
// `solve_with_assumptions(&[1, 2])` keeps the model x1 = x2 = true at
// level 1. Each builder then adds a constraint that this model breaks but a
// root-level model satisfies. The answer must be SAT, not a stuck UNSAT.

fn solved_with_both_true() -> Solver {
  let mut s = Solver::new();
  s.add_clause([1, 2]);
  assert_eq!(s.solve_with_assumptions(&[1, 2]), Some(true));
  assert_eq!((s.value(1), s.value(2)), (Some(true), Some(true)));
  s }

fn assert_sat_one_true(mut s: Solver) {
  assert_eq!(s.solve(), Some(true));
  let n = [1, 2].iter().filter(|&&v| s.value(v) == Some(true)).count();
  assert_eq!(n, 1); }

#[test]
fn add_clause_after_sat_solve() {
  // the exact case from the review
  let mut s = Solver::new();
  s.add_clause([1, 2]);
  assert_eq!(s.solve(), Some(true));
  s.add_clause([-1, -2]);
  assert_eq!(s.solve(), Some(true));
  let mut s = solved_with_both_true();
  s.add_clause([-1, -2]);
  assert_sat_one_true(s); }

#[test]
fn add_unit_after_sat_solve() {
  let mut s = solved_with_both_true();
  s.add_clause([-1]);
  assert_eq!(s.solve(), Some(true));
  assert_eq!((s.value(1), s.value(2)), (Some(false), Some(true))); }

#[test]
fn add_unit_batch_after_sat_solve() {
  let mut s = solved_with_both_true();
  s.add_unit_clauses_batch(&[-1]);
  assert_eq!(s.solve(), Some(true));
  assert_eq!((s.value(1), s.value(2)), (Some(false), Some(true))); }

#[test]
fn add_pb_atleast_after_sat_solve() {
  let mut s = solved_with_both_true();
  s.add_pb_atleast(&[-1, -2], &[1, 1], 1);
  assert_sat_one_true(s); }

#[test]
fn add_pb_eq_after_sat_solve() {
  let mut s = solved_with_both_true();
  s.add_pb_eq(&[1, 2], &[1, 1], 1);
  assert_sat_one_true(s); }

#[test]
fn add_pb_set_eq_after_sat_solve() {
  let mut s = solved_with_both_true();
  s.add_pb_set_eq(&[1, 2], &[1]);
  assert_sat_one_true(s); }

#[test]
fn add_xor_after_sat_solve() {
  let mut s = solved_with_both_true();
  s.add_xor(&[1, 2], true);
  assert_sat_one_true(s); }

#[test]
fn add_quad_pb_eq_after_sat_solve() {
  let mut s = solved_with_both_true();
  s.add_quad_pb_eq(&[1], &[2], &[1], 0);
  assert_sat_one_true(s); }

#[test]
fn add_quad_pb_range_after_sat_solve() {
  // 2*x1*x2 in [0, 1] means not both true.
  let mut s = solved_with_both_true();
  s.add_quad_pb_range(&[1, 1], &[2, 2], &[1, 1], 0, 1);
  assert_sat_one_true(s); }

#[test]
fn add_mdd_after_sat_solve() {
  // depth 1, branch = x | y<<1; branch 3 (both true) is dead.
  const LEAF: u32 = u32::MAX;
  let nodes = [[0, 0, 0, 0], [LEAF, LEAF, LEAF, 0]];
  let mut s = solved_with_both_true();
  s.add_mdd_constraint(&nodes, 1, 1, &[1], &[2]);
  assert_sat_one_true(s); }

#[test]
fn add_after_assume_frame_is_root_fact() {
  // A permanent add inside an assumption frame drops the frame.
  let mut s = Solver::new();
  s.add_clause([1, 2]);
  assert_eq!(s.push_assume_frame(&[1, 2]), Some(true));
  s.add_clause([-1]);
  assert_eq!(s.current_decision_level(), 0);
  assert_eq!(s.solve(), Some(true));
  assert_eq!(s.value(2), Some(true)); }

// ---- Checkpoint restore (finding 2) ---------------------------------------

#[test]
fn restore_removes_root_units_added_after_checkpoint() {
  // the exact case from the review
  let mut s = Solver::new();
  let cp = s.save_checkpoint();
  s.add_clause([1]);
  s.restore_checkpoint(cp);
  s.add_clause([-1]);
  assert_eq!(s.solve(), Some(true));
  assert_eq!(s.value(1), Some(false)); }

#[test]
fn restore_removes_root_propagation_from_removed_constraints() {
  // pre-checkpoint clause [-3, 4]; post-checkpoint PB forces 3, which
  // propagates 4 at the root. Both must go.
  let mut s = Solver::new();
  s.add_clause([-3, 4]);
  let cp = s.save_checkpoint();
  s.add_pb_atleast(&[3], &[1], 1);
  s.add_xor(&[5], true);
  s.restore_checkpoint(cp);
  s.add_clause([-4]);
  s.add_clause([-5]);
  assert_eq!(s.solve(), Some(true));
  assert_eq!((s.value(3), s.value(4), s.value(5)), (Some(false), Some(false), Some(false))); }

#[test]
fn restore_keeps_root_facts_from_before_checkpoint() {
  let mut s = Solver::new();
  s.add_clause([1]);
  let cp = s.save_checkpoint();
  s.add_clause([2]);
  s.restore_checkpoint(cp);
  s.add_clause([-1, 3]);
  assert_eq!(s.solve(), Some(true));
  assert_eq!(s.value(1), Some(true));
  assert_eq!(s.value(3), Some(true)); }

#[test]
fn restore_after_solve_at_decision_level() {
  let mut s = Solver::new();
  s.add_clause([1, 2]);
  let cp = s.save_checkpoint();
  s.add_clause([1]);
  assert_eq!(s.solve(), Some(true));
  s.restore_checkpoint(cp);
  s.add_clause([-1]);
  assert_eq!(s.solve(), Some(true));
  assert_eq!(s.value(2), Some(true)); }

#[test]
fn restore_clears_unsat_from_after_checkpoint() {
  let mut s = Solver::new();
  let cp = s.save_checkpoint();
  s.add_clause([1]);
  s.add_clause([-1]);
  assert_eq!(s.solve(), Some(false));
  s.restore_checkpoint(cp);
  assert_eq!(s.solve(), Some(true)); }

#[test]
fn restore_keeps_unsat_from_before_checkpoint() {
  let mut s = Solver::new();
  s.add_clause([1]);
  s.add_clause([-1]);
  let cp = s.save_checkpoint();
  s.restore_checkpoint(cp);
  assert_eq!(s.solve(), Some(false)); }

// ---- Quadratic PB widths (finding 3) --------------------------------------

#[test]
fn quad_pb_eq_coeff_above_u16() {
  let mut s = Solver::new();
  s.add_quad_pb_eq(&[1], &[2], &[65536], 65536);
  assert_eq!(s.solve(), Some(true));
  assert_eq!((s.value(1), s.value(2)), (Some(true), Some(true))); }

#[test]
fn quad_pb_range_coeff_above_u16() {
  // 2*65536*x1*x2 in [131072, 131073]: x1 = x2 = true.
  let mut s = Solver::new();
  s.add_quad_pb_range(&[1, 1], &[2, 2], &[65536, 65536], 131072, 131073);
  assert_eq!(s.solve(), Some(true));
  assert_eq!((s.value(1), s.value(2)), (Some(true), Some(true))); }

#[test]
fn quad_pb_eq_var_above_u16() {
  // var 65537 used to alias var 1.
  let mut s = Solver::new();
  s.add_clause([65537]);
  s.add_clause([-1]);
  s.add_quad_pb_eq(&[65537], &[2], &[1], 1);
  assert_eq!(s.solve(), Some(true));
  assert_eq!(s.value(2), Some(true)); }

#[test]
fn quad_pb_range_var_above_u16() {
  let mut s = Solver::new();
  s.add_clause([65537]);
  s.add_clause([-1]);
  s.add_quad_pb_range(&[65537, 65537], &[2, 2], &[1, 1], 1, 2);
  assert_eq!(s.solve(), Some(true));
  assert_eq!(s.value(2), Some(true)); }

#[test]
fn quad_pb_sum_above_i32() {
  // sum of coefficients 6e9 overflowed the i32 running sums.
  let mut s = Solver::new();
  s.add_quad_pb_eq(&[1, 3], &[2, 4], &[3_000_000_000, 3_000_000_000], 3_000_000_000);
  assert_eq!(s.solve(), Some(true));
  let t = |a, b| s.value(a) == Some(true) && s.value(b) == Some(true);
  assert!(t(1, 2) ^ t(3, 4)); }

#[test]
fn quad_pb_term_index_above_u16() {
  // 65537 terms x_i * y; only the last term may be true.
  let n = 65537;
  let y = n + 1;
  let a: Vec<i32> = (1..=n).collect();
  let b = vec![y; n as usize];
  let mut s = Solver::new();
  s.add_clause([y]);
  for v in 1..n { s.add_clause([-v]); }
  s.add_quad_pb_eq(&a, &b, &vec![1; n as usize], 1);
  assert_eq!(s.solve(), Some(true));
  assert_eq!(s.value(n), Some(true)); }

#[test]
fn pb_eq_coeff_sum_above_u32() {
  // the at-most side needs bound sum - target, which passes u32::MAX.
  let mut s = Solver::new();
  s.add_pb_eq(&[1, 2, 3], &[u32::MAX, u32::MAX, u32::MAX], u32::MAX);
  assert_eq!(s.solve(), Some(true));
  let n = [1, 2, 3].iter().filter(|&&v| s.value(v) == Some(true)).count();
  assert_eq!(n, 1); }

// ---- Long clauses (finding 4) ---------------------------------------------

#[test]
fn clause_of_65536_literals() {
  let mut s = Solver::new();
  s.add_clause(1..=65536);
  s.add_clause([-1]);
  s.add_clause([-2]);
  assert_eq!(s.solve(), Some(true));
  assert!((3..=65536).any(|v| s.value(v) == Some(true))); }

#[test]
fn clause_of_65536_literals_from_dimacs() {
  let mut text = String::from("p cnf 65536 3\n");
  for v in 1..=65536 { text += &format!("{v} "); }
  text += "0\n-1 0\n-2 0\n";
  assert_eq!(parse_dimacs(&text).solve(), Some(true)); }

// ---- DIMACS dump keeps contradictions (finding 5) -------------------------

#[test]
fn dump_keeps_clashing_units() {
  let mut s = Solver::new();
  s.add_clause([1]);
  s.add_clause([-1]);
  assert_eq!(reparse(&s).solve(), Some(false)); }

#[test]
fn dump_keeps_empty_clause() {
  let mut s = Solver::new();
  s.add_clause([1, 2]);
  s.add_clause(std::iter::empty());
  assert_eq!(reparse(&s).solve(), Some(false)); }

#[test]
fn dump_keeps_all_false_clause() {
  let mut s = Solver::new();
  s.add_clause([-1]);
  s.add_clause([-2]);
  s.add_clause([1, 2]);
  assert_eq!(reparse(&s).solve(), Some(false)); }

#[test]
fn dump_keeps_unsat_from_non_clause_constraint() {
  // PB at-least 2 of one literal can never hold.
  let mut s = Solver::new();
  s.add_clause([1, 2]);
  s.add_pb_atleast(&[1], &[1], 2);
  assert_eq!(reparse(&s).solve(), Some(false)); }

#[test]
fn dump_of_sat_formula_has_no_empty_clause() {
  let mut s = Solver::new();
  s.add_clause([1, 2]);
  let mut out = Vec::new();
  s.dump_dimacs(&mut out).unwrap();
  assert_eq!(String::from_utf8(out).unwrap(), "p cnf 2 1\n1 2 0\n"); }

// ---- clear_learnt_clauses (found next to finding 2) -----------------------

#[test]
fn clear_learnt_clauses_keeps_unsat() {
  let mut s = Solver::new();
  s.add_clause([1]);
  s.add_clause([-1]);
  s.clear_learnt_clauses();
  assert_eq!(s.solve(), Some(false)); }

#[test]
fn clear_learnt_clauses_keeps_watches_working() {
  // all four clauses over x1, x2: UNSAT. The rebuilt watches used to be
  // keyed on the wrong literal, so propagation missed them.
  let mut s = Solver::new();
  s.add_clause([1, 2, 3]);
  s.add_clause([-1, 2, 3]);
  s.add_clause([1, -2, 3]);
  s.add_clause([-1, -2, 3]);
  s.clear_learnt_clauses();
  s.add_clause([-3]);
  assert_eq!(s.solve(), Some(false));
  // with saved phases all false, only propagation can set x3 true.
  let mut s = Solver::new();
  s.add_clause([1, 2, 3]);
  s.add_clause([4, 5]);
  s.clear_learnt_clauses();
  s.set_phase(&[false; 5]);
  s.add_clause([-1]);
  s.add_clause([-2]);
  assert_eq!(s.solve(), Some(true));
  assert_eq!(s.value(3), Some(true)); }
