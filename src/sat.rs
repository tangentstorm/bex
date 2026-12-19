//! SAT solver integration for `bex` backed by the `radical` CDCL solver.
//!
//! This module re-exports the `radical` crate and provides Tseitin encodings
//! from `bex`'s boolean expression representations (`RawASTBase`, `ASTBase`,
//! and `BddBase`) into `radical::Solver`.

use std::collections::HashMap;
use std::fmt;

pub use radical;
pub use radical::{PropKind, Solver, SolverConfig};

use crate::ast::{ASTBase, RawASTBase};
use crate::bdd::BddBase;
use crate::fun::Fun;
use crate::nid::{self, NidFun, NID};
use crate::vid::VID;

/// Errors returned when encoding `bex` expressions into SAT.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SatError {
  /// A `NID` index was out of range or had an unexpected form for the base.
  InvalidNid(NID),
  /// An AST operation did not end with a valid function `NID`.
  UnsupportedOp(NID),
  /// A function `NID`'s arity did not match the number of arguments supplied.
  ArityMismatch { expected: u8, got: usize },
  /// The encoder exceeded `i32::MAX` DIMACS variables.
  TooManyVars,
}

impl fmt::Display for SatError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      SatError::InvalidNid(n) => write!(f, "invalid NID for SAT encoding: {n}"),
      SatError::UnsupportedOp(n) => write!(f, "unsupported AST op NID: {n}"),
      SatError::ArityMismatch { expected, got } => {
        write!(f, "function arity mismatch: expected {expected}, got {got}")
      }
      SatError::TooManyVars => write!(f, "DIMACS variable limit (i32::MAX) exceeded"),
    }
  }
}

impl std::error::Error for SatError {}

/// A satisfying variable assignment returned by `SatEncoder`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SatSolution {
  pub assignment: HashMap<VID, bool>,
}

impl SatSolution {
  /// Look up the boolean value assigned to variable `v`.
  pub fn get(&self, v: VID) -> Option<bool> {
    self.assignment.get(&v).copied()
  }

  /// Convert the assignment into a `VID -> NID` map suitable for `Base::eval`.
  pub fn to_nid_map(&self) -> HashMap<VID, NID> {
    self.assignment
      .iter()
      .map(|(&v, &b)| (v, NID::from_bit(b)))
      .collect()
  }
}

/// Outcome of a SAT query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SatResult {
  /// Satisfiable with the given model over all encoded `VID`s.
  Sat(SatSolution),
  /// Unsatisfiable.
  Unsat,
  /// Solver stopped before deciding (for example, conflict limit reached).
  Unknown,
}

/// Incremental Tseitin encoder from `bex` DAGs into a `radical::Solver`.
pub struct SatEncoder {
  solver: Solver,
  next_var: i32,
  true_var: Option<i32>,
  vid_to_var: HashMap<VID, i32>,
  var_to_vid: Vec<(i32, VID)>,
  ast_cache: HashMap<NID, i32>,
  bdd_cache: HashMap<NID, i32>,
}

impl Default for SatEncoder {
  fn default() -> Self {
    Self::new()
  }
}

impl SatEncoder {
  /// Create a new encoder with `SolverConfig::default()`.
  pub fn new() -> Self {
    Self::with_config(SolverConfig::default())
  }

  /// Create a new encoder with a custom `SolverConfig`.
  pub fn with_config(config: SolverConfig) -> Self {
    let mut solver = Solver::new();
    solver.config = config;
    Self {
      solver,
      next_var: 1,
      true_var: None,
      vid_to_var: HashMap::new(),
      var_to_vid: Vec::new(),
      ast_cache: HashMap::new(),
      bdd_cache: HashMap::new(),
    }
  }

  /// Borrow the underlying `radical::Solver`.
  pub fn solver(&self) -> &Solver {
    &self.solver
  }

  /// Mutably borrow the underlying `radical::Solver`.
  pub fn solver_mut(&mut self) -> &mut Solver {
    &mut self.solver
  }

  /// Allocate a fresh 1-indexed DIMACS variable.
  fn fresh_var(&mut self) -> Result<i32, SatError> {
    if self.next_var == i32::MAX {
      return Err(SatError::TooManyVars);
    }
    let v = self.next_var;
    self.next_var += 1;
    Ok(v)
  }

  /// Return a DIMACS literal fixed to `true` via a unit clause.
  fn true_lit(&mut self) -> Result<i32, SatError> {
    if let Some(v) = self.true_var {
      return Ok(v);
    }
    let v = self.fresh_var()?;
    self.solver.add_clause([v]);
    self.true_var = Some(v);
    Ok(v)
  }

  /// Get or allocate the positive DIMACS variable for `v`.
  pub fn var_for_vid(&mut self, v: VID) -> Result<i32, SatError> {
    if let Some(&var) = self.vid_to_var.get(&v) {
      return Ok(var);
    }
    let var = self.fresh_var()?;
    self.vid_to_var.insert(v, var);
    self.var_to_vid.push((var, v));
    Ok(var)
  }

  /// Add a CNF clause after deduplicating literals and dropping tautologies.
  fn add_clean_clause(&mut self, lits: &[i32]) {
    let mut cleaned: Vec<i32> = Vec::with_capacity(lits.len());
    for &lit in lits {
      if cleaned.contains(&-lit) {
        return; // tautology: always satisfied
      }
      if !cleaned.contains(&lit) {
        cleaned.push(lit);
      }
    }
    self.solver.add_clause(cleaned);
  }

  /// Encode `out <=> f(args[0..ar])` for any `NidFun` of arity `0..=5`.
  ///
  /// Only truth-table rows `0..(1 << ar)` are inspected; unused bits are ignored.
  fn encode_fun_gate(&mut self, f: NidFun, args: &[i32]) -> Result<i32, SatError> {
    let ar = f.arity();
    if ar > 5 {
      return Err(SatError::UnsupportedOp(f.to_nid()));
    }
    if args.len() != ar as usize {
      return Err(SatError::ArityMismatch {
        expected: ar,
        got: args.len(),
      });
    }
    let tbl = f.tbl();
    let out = self.fresh_var()?;
    let rows = 1u32 << ar;
    let mut clause: Vec<i32> = Vec::with_capacity(ar as usize + 1);
    for row in 0..rows {
      clause.clear();
      for (i, &arg_lit) in args.iter().enumerate() {
        let bit_is_one = ((row >> i) & 1) != 0;
        clause.push(if bit_is_one { -arg_lit } else { arg_lit });
      }
      let out_is_one = ((tbl >> (rows - 1 - row)) & 1) != 0;
      clause.push(if out_is_one { out } else { -out });
      self.add_clean_clause(&clause);
    }
    Ok(out)
  }

  /// Encode a standalone `NidFun` over its embedded `f.vars()`.
  fn encode_standalone_fun(&mut self, f: NidFun) -> Result<i32, SatError> {
    let (ar, vs) = f.vars();
    let mut args = Vec::with_capacity(ar as usize);
    for &vi in &vs[..ar as usize] {
      args.push(self.var_for_vid(VID::var(vi))?);
    }
    self.encode_fun_gate(f, &args)
  }

  /// Encode an AST node `root` from `base` via Tseitin transformation.
  ///
  /// Returns a DIMACS literal that is true iff `root` evaluates to `I`.
  /// Note: use a separate `SatEncoder` when switching to a different `RawASTBase`
  /// because node caches are keyed by `NID`.
  pub fn encode_ast(&mut self, base: &RawASTBase, root: NID) -> Result<i32, SatError> {
    if root.is_const() {
      let t = self.true_lit()?;
      return Ok(if root == nid::I { t } else { -t });
    }
    if root.is_vid() {
      let v = self.var_for_vid(root.vid())?;
      return Ok(if root.is_inv() { -v } else { v });
    }
    let raw = root.raw();
    if let Some(&lit) = self.ast_cache.get(&raw) {
      return Ok(if root.is_inv() { -lit } else { lit });
    }
    let out = if let Some(f) = raw.to_fun() {
      self.encode_standalone_fun(f)?
    } else if raw.is_ixn() {
      let idx = raw.idx();
      let ops = base.bits.get(idx).ok_or(SatError::InvalidNid(root))?;
      let rpn: Vec<NID> = ops.to_rpn().copied().collect();
      let (&f_nid, arg_nids) = rpn.split_last().ok_or(SatError::UnsupportedOp(root))?;
      let f = f_nid.to_fun().ok_or(SatError::UnsupportedOp(f_nid))?;
      if arg_nids.len() != f.arity() as usize {
        return Err(SatError::ArityMismatch {
          expected: f.arity(),
          got: arg_nids.len(),
        });
      }
      let mut arg_lits = Vec::with_capacity(arg_nids.len());
      for &a in arg_nids {
        arg_lits.push(self.encode_ast(base, a)?);
      }
      self.encode_fun_gate(f, &arg_lits)?
    } else {
      return Err(SatError::InvalidNid(root));
    };
    self.ast_cache.insert(raw, out);
    Ok(if root.is_inv() { -out } else { out })
  }

  /// Encode a BDD node `root` from `base` via Tseitin ITE transformation.
  ///
  /// Returns a DIMACS literal that is true iff `root` evaluates to `I`.
  /// Note: use a separate `SatEncoder` when switching to a different `BddBase`
  /// because node caches are keyed by `NID`.
  pub fn encode_bdd(&mut self, base: &BddBase, root: NID) -> Result<i32, SatError> {
    if root.is_const() {
      let t = self.true_lit()?;
      return Ok(if root == nid::I { t } else { -t });
    }
    if root.is_vid() {
      let v = self.var_for_vid(root.vid())?;
      return Ok(if root.is_inv() { -v } else { v });
    }
    let raw = root.raw();
    if let Some(&lit) = self.bdd_cache.get(&raw) {
      return Ok(if root.is_inv() { -lit } else { lit });
    }
    let out = if let Some(f) = raw.to_fun() {
      self.encode_standalone_fun(f)?
    } else {
      // try_get_vhl checks the tag and that the node index is stored,
      // so stale or malformed NIDs give an error, never a panic.
      let (vid, hi, lo) = base.try_get_vhl(raw).ok_or(SatError::InvalidNid(root))?;
      let v_lit = self.var_for_vid(vid)?;
      let hi_lit = self.encode_bdd(base, hi)?;
      let lo_lit = self.encode_bdd(base, lo)?;
      let out = self.fresh_var()?;
      // out <=> (v ? hi : lo)
      self.add_clean_clause(&[-v_lit, -hi_lit, out]);
      self.add_clean_clause(&[-v_lit, hi_lit, -out]);
      self.add_clean_clause(&[v_lit, -lo_lit, out]);
      self.add_clean_clause(&[v_lit, lo_lit, -out]);
      out
    };
    self.bdd_cache.insert(raw, out);
    Ok(if root.is_inv() { -out } else { out })
  }

  /// Assert that `root` in `base` evaluates to `I`.
  pub fn assert_ast(&mut self, base: &RawASTBase, root: NID) -> Result<(), SatError> {
    let lit = self.encode_ast(base, root)?;
    self.solver.add_clause([lit]);
    Ok(())
  }

  /// Assert that `root` in `base` evaluates to `I`.
  pub fn assert_ast_base(&mut self, base: &ASTBase, root: NID) -> Result<(), SatError> {
    self.assert_ast(base.raw_ast(), root)
  }

  /// Assert that `root` in `base` evaluates to `I`.
  pub fn assert_bdd(&mut self, base: &BddBase, root: NID) -> Result<(), SatError> {
    let lit = self.encode_bdd(base, root)?;
    self.solver.add_clause([lit]);
    Ok(())
  }

  /// Extract the current model over all encoded `VID`s.
  fn extract_solution(&self) -> SatSolution {
    let mut assignment = HashMap::with_capacity(self.var_to_vid.len());
    for &(var, vid) in &self.var_to_vid {
      let val = self.solver.value(var).unwrap_or(false);
      assignment.insert(vid, val);
    }
    SatSolution { assignment }
  }

  /// Solve the encoded constraints.
  pub fn solve(&mut self) -> SatResult {
    match self.solver.solve() {
      Some(true) => SatResult::Sat(self.extract_solution()),
      Some(false) => SatResult::Unsat,
      None => SatResult::Unknown,
    }
  }

  /// Enumerate up to `limit` distinct solutions over the encoded `VID`s.
  pub fn solve_all(&mut self, limit: usize) -> Vec<SatSolution> {
    let mut sols = Vec::new();
    while sols.len() < limit {
      match self.solver.solve() {
        Some(true) => {
          let sol = self.extract_solution();
          if self.var_to_vid.is_empty() {
            sols.push(sol);
            break;
          }
          let block: Vec<i32> = self
            .var_to_vid
            .iter()
            .map(|&(var, vid)| if sol.assignment.get(&vid).copied().unwrap_or(false) { -var } else { var })
            .collect();
          sols.push(sol);
          self.solver.reset();
          self.solver.add_clause(block);
        }
        Some(false) | None => break,
      }
    }
    sols
  }
}

/// Solve a single `RawASTBase` node for satisfiability.
pub fn solve_ast(base: &RawASTBase, root: NID) -> Result<SatResult, SatError> {
  let mut enc = SatEncoder::new();
  enc.assert_ast(base, root)?;
  Ok(enc.solve())
}

/// Solve a single `ASTBase` node for satisfiability.
pub fn solve_ast_base(base: &ASTBase, root: NID) -> Result<SatResult, SatError> {
  solve_ast(base.raw_ast(), root)
}

/// Solve a single `BddBase` node for satisfiability.
pub fn solve_bdd(base: &BddBase, root: NID) -> Result<SatResult, SatError> {
  let mut enc = SatEncoder::new();
  enc.assert_bdd(base, root)?;
  Ok(enc.solve())
}

/// Enumerate up to `limit` distinct solutions for a `RawASTBase` node.
pub fn all_solutions_ast(
  base: &RawASTBase,
  root: NID,
  limit: usize,
) -> Result<Vec<SatSolution>, SatError> {
  let mut enc = SatEncoder::new();
  enc.assert_ast(base, root)?;
  Ok(enc.solve_all(limit))
}

/// Enumerate up to `limit` distinct solutions for a `BddBase` node.
pub fn all_solutions_bdd(
  base: &BddBase,
  root: NID,
  limit: usize,
) -> Result<Vec<SatSolution>, SatError> {
  let mut enc = SatEncoder::new();
  enc.assert_bdd(base, root)?;
  Ok(enc.solve_all(limit))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::base::Base;
  use crate::nid::{I, O};
  use crate::ops;

  #[test]
  fn constants_ast_and_bdd() {
    let ast = RawASTBase::empty();
    assert_eq!(
      solve_ast(&ast, I).unwrap(),
      SatResult::Sat(SatSolution {
        assignment: HashMap::new()
      })
    );
    assert_eq!(solve_ast(&ast, O).unwrap(), SatResult::Unsat);
    assert_eq!(all_solutions_ast(&ast, I, 10).unwrap().len(), 1);
    assert_eq!(all_solutions_ast(&ast, O, 10).unwrap().len(), 0);

    let bdd = BddBase::new();
    assert_eq!(
      solve_bdd(&bdd, I).unwrap(),
      SatResult::Sat(SatSolution {
        assignment: HashMap::new()
      })
    );
    assert_eq!(solve_bdd(&bdd, O).unwrap(), SatResult::Unsat);
    assert_eq!(all_solutions_bdd(&bdd, I, 10).unwrap().len(), 1);
    assert_eq!(all_solutions_bdd(&bdd, O, 10).unwrap().len(), 0);
  }

  #[test]
  fn single_var_and_negation() {
    let ast = RawASTBase::empty();
    let x0 = NID::var(0);
    let sols_pos = all_solutions_ast(&ast, x0, 10).unwrap();
    assert_eq!(sols_pos.len(), 1);
    assert_eq!(sols_pos[0].get(VID::var(0)), Some(true));

    let sols_neg = all_solutions_ast(&ast, !x0, 10).unwrap();
    assert_eq!(sols_neg.len(), 1);
    assert_eq!(sols_neg[0].get(VID::var(0)), Some(false));
  }

  #[test]
  fn all_dyadic_ops_match_eval() {
    let mut ast = RawASTBase::empty();
    let x0 = NID::var(0);
    let x1 = NID::var(1);
    let gates = [
      (ops::AND, 1usize),
      (ops::VEL, 3),
      (ops::XOR, 2),
      (ops::EQL, 2),
      (ops::IMP, 3),
      (ops::NAND, 3),
      (ops::NOR, 1),
    ];
    for (gate, expected_count) in gates {
      let n = ast.nid(ops::rpn(&[x0, x1, gate.to_nid()]));
      let sols = all_solutions_ast(&ast, n, 16).unwrap();
      assert_eq!(sols.len(), expected_count, "wrong count for {gate:?}");
      for sol in &sols {
        let kv = sol.to_nid_map();
        assert_eq!(ast.eval(n, &kv), I, "model failed eval for {gate:?}");
      }
      let neg_sols = all_solutions_ast(&ast, !n, 16).unwrap();
      assert_eq!(neg_sols.len(), 4 - expected_count);
      for sol in &neg_sols {
        let kv = sol.to_nid_map();
        assert_eq!(ast.eval(!n, &kv), I);
      }
    }
  }

  #[test]
  fn triadic_and_high_arity_fun_truth_tables() {
    let mut ast = RawASTBase::empty();
    let x0 = NID::var(0);
    let x1 = NID::var(1);
    let x2 = NID::var(2);
    for (gate, expected_count) in [
      (ops::ITE, 4usize),
      (ops::MAJ, 4),
      (ops::XOR3, 4),
      (ops::ANF, 4),
    ] {
      let n = ast.nid(ops::rpn(&[x0, x1, x2, gate.to_nid()]));
      let sols = all_solutions_ast(&ast, n, 16).unwrap();
      assert_eq!(sols.len(), expected_count);
      for sol in &sols {
        let kv = sol.to_nid_map();
        assert_eq!(ast.eval(n, &kv), I);
      }
    }

    // Standalone 4-variable NidFun (only 16 rows are real data; unused bits ignored).
    // f(x0, x1, x2, x3) = x0 & !x1 & x2 & x3 -> only row 0b1101 = 13 is true.
    let row = 0b1101u32;
    let tbl = 1u32 << (15 - row);
    let f = NID::fun_with_vars(&[0, 1, 2, 3], tbl);
    let sols = all_solutions_ast(&ast, f.to_nid(), 32).unwrap();
    assert_eq!(sols.len(), 1);
    assert_eq!(sols[0].get(VID::var(0)), Some(true));
    assert_eq!(sols[0].get(VID::var(1)), Some(false));
    assert_eq!(sols[0].get(VID::var(2)), Some(true));
    assert_eq!(sols[0].get(VID::var(3)), Some(true));
  }

  #[test]
  fn aliased_and_repeated_vids() {
    let mut ast = RawASTBase::empty();
    let x = NID::var(0);

    let same_and = ast.nid(ops::and(x, x));
    let sols = all_solutions_ast(&ast, same_and, 10).unwrap();
    assert_eq!(sols.len(), 1);
    assert_eq!(sols[0].get(VID::var(0)), Some(true));

    let contra = ast.nid(ops::and(x, !x));
    assert_eq!(solve_ast(&ast, contra).unwrap(), SatResult::Unsat);

    let xor_same = ast.nid(ops::xor(x, x));
    assert_eq!(solve_ast(&ast, xor_same).unwrap(), SatResult::Unsat);

    let xor_flip = ast.nid(ops::xor(x, !x));
    let sols = all_solutions_ast(&ast, xor_flip, 10).unwrap();
    assert_eq!(sols.len(), 2);

    let ite_alias = ast.nid(ops::ite(x, x, !x));
    let sols = all_solutions_ast(&ast, ite_alias, 10).unwrap();
    assert_eq!(sols.len(), 2);
  }

  #[test]
  fn shared_diamond_ast_and_ast_base() {
    let mut base = ASTBase::empty();
    let x0 = NID::var(0);
    let x1 = NID::var(1);
    let x2 = NID::var(2);
    let mid = base.xor(x0, x1);
    let left = base.and(mid, x2);
    let right = base.or(mid, !x2);
    let top = base.and(left, right);

    let SatResult::Sat(sol) = solve_ast_base(&base, top).unwrap() else {
      panic!("expected SAT");
    };
    let kv = sol.to_nid_map();
    assert_eq!(base.raw_ast_mut().eval(top, &kv), I);
  }

  #[test]
  fn bdd_encode_and_3bit_multiplier_factoring() {
    // Find all 3-bit pairs (a, b) with a * b == 6 => (1,6), (2,3), (3,2), (6,1).
    let mut bdd = BddBase::new();
    let a = [NID::var(0), NID::var(1), NID::var(2)];
    let b = [NID::var(3), NID::var(4), NID::var(5)];

    let mut prod = [O; 6];
    for i in 0..3 {
      let mut carry = O;
      for j in 0..3 {
        let pp = bdd.and(a[i], b[j]);
        let s0 = bdd.xor(prod[i + j], pp);
        let sum = bdd.xor(s0, carry);
        let c0 = bdd.and(prod[i + j], pp);
        let c1 = bdd.and(s0, carry);
        carry = bdd.or(c0, c1);
        prod[i + j] = sum;
      }
      prod[i + 3] = carry;
    }

    let target = 6u32;
    let mut eq = I;
    for (bit, &p_nid) in prod.iter().enumerate() {
      let want = ((target >> bit) & 1) != 0;
      let lit = if want { p_nid } else { !p_nid };
      eq = bdd.and(eq, lit);
    }

    let sols = all_solutions_bdd(&bdd, eq, 32).unwrap();
    let mut pairs: Vec<(u32, u32)> = sols
      .iter()
      .map(|sol| {
        let kv = sol.to_nid_map();
        assert_eq!(bdd.eval(eq, &kv), I);
        let av = (0..3u32)
          .filter(|&i| sol.get(VID::var(i)) == Some(true))
          .map(|i| 1u32 << i)
          .sum();
        let bv = (0..3u32)
          .filter(|&i| sol.get(VID::var(3 + i)) == Some(true))
          .map(|i| 1u32 << i)
          .sum();
        (av, bv)
      })
      .collect();
    pairs.sort();
    assert_eq!(pairs, vec![(1, 6), (2, 3), (3, 2), (6, 1)]);
  }

  #[test]
  fn incremental_mixed_ast_and_bdd_constraints() {
    let mut ast = RawASTBase::empty();
    let mut bdd = BddBase::new();
    let x0 = NID::var(0);
    let x1 = NID::var(1);
    let x2 = NID::var(2);

    let ast_c = ast.nid(ops::xor(x0, x1));
    let bdd_c = bdd.and(x1, x2);

    let mut enc = SatEncoder::new();
    enc.assert_ast(&ast, ast_c).unwrap();
    enc.assert_bdd(&bdd, bdd_c).unwrap();

    let sols = enc.solve_all(10);
    assert_eq!(sols.len(), 1);
    assert_eq!(sols[0].get(VID::var(0)), Some(false));
    assert_eq!(sols[0].get(VID::var(1)), Some(true));
    assert_eq!(sols[0].get(VID::var(2)), Some(true));
  }

  #[test]
  fn invalid_nid_returns_error_not_panic() {
    let ast = RawASTBase::empty();
    let bad = NID::ixn(9999);
    assert_eq!(solve_ast(&ast, bad), Err(SatError::InvalidNid(bad)));
  }

  #[test]
  fn direct_radical_solver_reexport() {
    let mut s = Solver::new();
    s.add_clause([1, 2]);
    s.add_clause([-1]);
    assert_eq!(s.solve(), Some(true));
    assert_eq!(s.value(1), Some(false));
    assert_eq!(s.value(2), Some(true));
  }

  #[test]
  fn boundary_arity_0_1_5_fun_gates() {
    let ast = RawASTBase::empty();
    // arity 0: constant false (tbl=0) and constant true (tbl=1)
    let f0_false = NID::fun(0, 0);
    let f0_true = NID::fun(0, 1);
    assert_eq!(solve_ast(&ast, f0_false.to_nid()).unwrap(), SatResult::Unsat);
    assert_eq!(all_solutions_ast(&ast, f0_true.to_nid(), 10).unwrap().len(), 1);

    // arity 1: identity (row 0 -> 0, row 1 -> 1 => tbl = 0b01) and negation (tbl = 0b10)
    let mut ast_mut = RawASTBase::empty();
    let x0 = NID::var(0);
    let id1 = ast_mut.nid(ops::rpn(&[x0, NID::fun(1, 0b01).to_nid()]));
    let neg1 = ast_mut.nid(ops::rpn(&[x0, NID::fun(1, 0b10).to_nid()]));
    let s_id = all_solutions_ast(&ast_mut, id1, 10).unwrap();
    assert_eq!(s_id.len(), 1);
    assert_eq!(s_id[0].get(VID::var(0)), Some(true));
    let s_neg = all_solutions_ast(&ast_mut, neg1, 10).unwrap();
    assert_eq!(s_neg.len(), 1);
    assert_eq!(s_neg[0].get(VID::var(0)), Some(false));

    // arity 5: only row 0 (all false, bit 31) and row 31 (all true, bit 0) are true
    let tbl5 = (1u32 << 31) | 1u32;
    let f5 = NID::fun_with_vars(&[0, 1, 2, 3, 4], tbl5);
    let s5 = all_solutions_ast(&ast, f5.to_nid(), 64).unwrap();
    assert_eq!(s5.len(), 2);
    for sol in &s5 {
      let bits: Vec<bool> = (0..5u32).map(|i| sol.get(VID::var(i)).unwrap()).collect();
      assert!(bits.iter().all(|&b| b) || bits.iter().all(|&b| !b));
    }
  }

  #[test]
  fn invalid_bdd_nid_returns_error() {
    let bdd = BddBase::new();
    let bad = NID::ixn(42);
    assert_eq!(solve_bdd(&bdd, bad), Err(SatError::InvalidNid(bad)));
  }


  #[test]
  fn bdd_nid_index_out_of_range_returns_error() {
    // Empty base: any stored-node index is out of range.
    let bdd = BddBase::new();
    for bad in [NID::from_vid_idx(VID::var(0), 9999), !NID::from_vid_idx(VID::vir(3), 9999)] {
      assert_eq!(solve_bdd(&bdd, bad), Err(SatError::InvalidNid(bad)));
      assert_eq!(all_solutions_bdd(&bdd, bad, 4), Err(SatError::InvalidNid(bad)));
    }
    // Non-empty base: an index one past the end is out of range.
    let mut bdd = BddBase::new();
    let n = bdd.and(NID::var(0), NID::var(1));
    let bad = NID::from_vid_idx(VID::var(0), bdd.len());
    assert_eq!(solve_bdd(&bdd, bad), Err(SatError::InvalidNid(bad)));
    // A bad child reached through a valid node is checked the same way.
    let mut enc = SatEncoder::new();
    assert!(enc.encode_bdd(&bdd, n).is_ok());
    assert_eq!(enc.encode_bdd(&bdd, bad), Err(SatError::InvalidNid(bad)));
  }

  #[test]
  fn assert_after_solve_is_not_checked_against_model() {
    // x0 | x1, solve, then assert the opposite of the model's x0.
    let mut ast = RawASTBase::empty();
    let x0 = NID::var(0);
    let x1 = NID::var(1);
    let c = ast.nid(ops::vel(x0, x1));
    let mut enc = SatEncoder::new();
    enc.assert_ast(&ast, c).unwrap();
    let v0 = match enc.solve() { SatResult::Sat(sol) => sol.get(VID::var(0)).unwrap(), r => panic!("{r:?}") };
    let opp = if v0 { !x0 } else { x0 };
    let mut bdd = BddBase::new();
    let opp_bdd = bdd.and(opp, I);
    enc.assert_bdd(&bdd, opp_bdd).unwrap();
    match enc.solve() {
      SatResult::Sat(sol) => {
        assert_eq!(sol.get(VID::var(0)), Some(!v0));
        if v0 { assert_eq!(sol.get(VID::var(1)), Some(true)); }
      }
      r => panic!("expected SAT, got {r:?}"),
    }
  }
}
