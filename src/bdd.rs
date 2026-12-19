//! A module for efficient implementation of binary decision diagrams.
extern crate num_cpus;
use std::collections::{HashMap,HashSet};
use crate::base::Base;
use crate::reg::Reg;
use crate::vhl::Walkable;
use crate::nid::{NID,O,I};
use crate::vid::{VID,VidOrdering,topmost_of3};
use crate::Fun;
use crate::wip;

mod bdd_sols;
pub mod bdd_swarm; use self::bdd_swarm::*;



/// An if/then/else triple. Like VHL, but all three slots are NIDs.
#[derive(Debug, Default, PartialEq, Eq, Hash, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ITE {pub i:NID, pub t:NID, pub e:NID}  // nopub!! only public for WorkState
impl ITE {
  pub fn top_vid(&self)->VID {
    let (i,t,e) = (self.i.vid(), self.t.vid(), self.e.vid());
    topmost_of3(i,t,e) }}

/// This represents the result of normalizing an ITE. There are three conditions:
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Norm {
  /// used when the ITE simplifies to a single NID.
  Nid(NID),
  /// a normalized ITE.
  Ite(NormIteKey),
  /// a normalized, inverted ITE.
  Not(NormIteKey)}

impl Norm {
  pub fn to_key(&self)->NormIteKey {
    match self {
      Norm::Nid(_) => panic!("Norm::Nid cannot be a key!"),
      Norm::Not(_) => panic!("Norm::Not cannot be a key!"),
      Norm::Ite(ite) => *ite}}
  pub fn is_inv(&self)->bool {
    match self {
      Norm::Nid(x) => x.is_inv(),
      Norm::Not(_) => true,
      Norm::Ite(_) => false}}}

/// a normalized ITE suitable for use as a key in the computed cache
#[derive(Eq,PartialEq,Hash,Debug,Default,Clone,Copy,serde::Serialize,serde::Deserialize)]
pub struct NormIteKey(pub ITE); // nopub



impl ITE {
  /// choose normal form for writing this triple. Algorithm based on:
  /// "Efficient Implementation of a BDD Package"
  /// <http://www.cs.cmu.edu/~emc/15817-f08/bryant-bdd-1991.pdf>
  pub fn norm(f0:NID, g0:NID, h0:NID)->Norm {
    let mut f = f0; let mut g = g0; let mut h = h0;
    loop {
      if f.is_const() { return Norm::Nid(if f==I { g } else { h }) }  // (I/O, _, _)
      if g==h { return Norm::Nid(g) }                                 // (_, g, g)
      if g==f { if h.is_const() {
                return Norm::Nid(if h==I { I } else { f }) } // (f, f, I/O)
                else { g=I }}
      else if g.is_const() && h.is_const() { // both const, and we know g!=h
        return if g==I { Norm::Nid(f) } else { Norm::Nid(!f) }}
      else {
        let nf = !f;
        if      g==nf { g=O }
        else if h==nf { h=I }
        else if h==f  { h=O }
        else {
          let (fv, fi) = (f.vid(), f.idx());
          macro_rules! cmp { ($x0:expr,$x1:expr) => {
            { let x0=$x0; ((x0.is_above(&fv)) || ((x0==fv) && ($x1<fi))) }}}
          if g.is_const() && cmp!(h.vid(),h.idx()) {
            if g==I { g = f;  f = h;  h = g;  g = I; }
            else    { f = !h; g = O;  h = nf; }}
          else if h.is_const() && cmp!(g.vid(),g.idx()) {
            if h==I { f = !g; g = nf; h = I; }
            else    { h = f;  f = g;  g = h;  h = O; }}
          else {
            let ng = !g;
            if (h==ng) && cmp!(g.vid(), g.idx()) { h=f; f=g; g=h; h=nf; }
            // choose form where first 2 slots are NOT inverted:
            // from { (f,g,h), (¬f,h,g), ¬(f,¬g,¬h), ¬(¬f,¬g,¬h) }
            else if f.is_inv() { f=g; g=h; h=f; f=nf; }
            else if g.is_inv() { return match ITE::norm(f,ng,!h) {
              Norm::Nid(nid) => Norm::Nid(!nid),
              Norm::Not(ite) => Norm::Ite(ite),
              Norm::Ite(ite) => Norm::Not(ite)}}
            else { return Norm::Ite(NormIteKey(ITE{i:f, t:g, e:h})) }}}}}} }


/// Finally, we put everything together. This is the top-level type for this crate.
#[derive(Debug)]
pub struct BddBase {
  pub swarm: BddSwarm, // TODO: nopub
  /// when true, use direct single-threaded recursion for ITE with a local
  /// FxHashMap cache, bypassing swarm dispatch overhead. Best for workloads
  /// that build BDDs bottom-up with many small, sequential operations (e.g.
  /// the bdd-benchmark queens/tic-tac-toe tests). Default: false (use swarm).
  direct_ite: bool,
  /// fast local cache used when `direct_ite` is enabled.
  ite_cache: fxhash::FxHashMap<NormIteKey, NID>}

impl BddBase {

  pub fn new()->BddBase {
    BddBase{swarm: BddSwarm::new(),
      direct_ite:false, ite_cache:fxhash::FxHashMap::default()}}

  pub fn new_with_threads(n:usize)->BddBase {
    BddBase{swarm: BddSwarm::new_with_threads(n),
      direct_ite:false, ite_cache:fxhash::FxHashMap::default()}}

  /// Opt into direct single-threaded ITE recursion. This avoids the swarm
  /// channel-dispatch overhead at the cost of giving up intra-operation
  /// parallelism. Useful for bottom-up BDD construction workloads.
  pub fn set_direct_ite(&mut self, on:bool) { self.direct_ite = on; }

  /// Save the swarm's intermediate state (node base + computed cache,
  /// including in-progress WIPs) to a JSON string. See `BddSwarm::save_json`.
  /// (Named `save_swarm_json` to avoid clashing with the subgraph-exporting
  /// `to_json`/`load_json`/`from_json` methods below.)
  pub fn save_swarm_json(&self)->Result<String, serde_json::Error> { self.swarm.save_json() }

  /// Load a `BddBase` from JSON previously produced by `save_swarm_json`.
  /// The direct-ITE cache is not part of the swarm state, so it starts
  /// out empty/disabled, as in `BddBase::new()`.
  pub fn load_swarm_json(s:&str)->Result<BddBase, serde_json::Error> {
    Ok(BddBase{ swarm: BddSwarm::load_json(s)?,
      direct_ite:false, ite_cache:fxhash::FxHashMap::default() }) }

  /// return (hi, lo) pair for the given nid. used internally
  #[inline] fn tup(&self, n:NID)->(NID,NID) { self.swarm.tup(n) }

  pub fn get_vhl(&self, n:NID)->(VID,NID,NID) {
    let (hi, lo) = self.tup(n); (n.vid(), hi, lo) }

  /// Like `get_vhl`, but for a stored node only: returns `None` when `n`
  /// is not a stored node of this base (a constant, a variable, a
  /// function, an IXN node, or an index past the end of the node table).
  pub fn try_get_vhl(&self, n:NID)->Option<(VID,NID,NID)> {
    if n.is_const() || n.is_vid() || n.is_fun() || n.is_ixn() { return None }
    if !n.vid().is_var() && !n.vid().is_vir() { return None }
    if n.idx() >= self.len() { return None }
    Some(self.get_vhl(n)) }

  // clear all data from the cache (mostly for benchmarks)
  pub fn reset(&mut self) { self.swarm.reset(); self.ite_cache = fxhash::FxHashMap::default(); }

  pub fn len(&self)->usize { self.swarm.len() }
  #[must_use] pub fn is_empty(&self) -> bool { self.len() == 0 }


  // public node constructors

  pub fn  gt(&mut self, x:NID, y:NID)->NID { self.ite(x, !y, O) }
  pub fn  lt(&mut self, x:NID, y:NID)->NID { self.ite(x, O, y) }

  /// all-purpose node creation/lookup. Dispatches to the swarm by default,
  /// or to direct single-threaded recursion when `set_direct_ite(true)` is set.
  #[inline] pub fn ite(&mut self, f:NID, g:NID, h:NID)->NID {
    if self.direct_ite { return self.ite_local(f, g, h); }
    match ITE::norm(f,g,h) {
      Norm::Nid(n) => n,
      Norm::Ite(ite) => {
        if let Some(r) = crate::tbl::table_ite(ite.0.i, ite.0.t, ite.0.e) { return r; }
        if let Some(r) = self.swarm.get_done(&ite) { return r; }
        self.swarm.run_swarm_job(ite) }
      Norm::Not(ite) => {
        if let Some(r) = crate::tbl::table_ite(ite.0.i, ite.0.t, ite.0.e) { return !r; }
        if let Some(r) = self.swarm.get_done(&ite) { return !r; }
        !self.swarm.run_swarm_job(ite) }}}

  /// Direct single-threaded ITE with a fast local FxHashMap cache.
  /// Avoids the swarm channel-dispatch overhead per call.
  #[inline] fn ite_local(&mut self, f:NID, g:NID, h:NID)->NID {
    match ITE::norm(f,g,h) {
      Norm::Nid(n) => n,
      Norm::Ite(ite) => {
        if let Some(r) = crate::tbl::table_ite(ite.0.i, ite.0.t, ite.0.e) { return r; }
        if let Some(&r) = self.ite_cache.get(&ite) { return r; }
        let r = self.ite_direct(ite.0);
        self.ite_cache.insert(ite, r);
        r }
      Norm::Not(ite) => {
        if let Some(r) = crate::tbl::table_ite(ite.0.i, ite.0.t, ite.0.e) { return !r; }
        if let Some(&r) = self.ite_cache.get(&ite) { return !r; }
        let r = self.ite_direct(ite.0);
        self.ite_cache.insert(ite, r);
        !r }}}

  /// Shannon-decompose an already-normalized ITE and build its result node.
  fn ite_direct(&mut self, ite:ITE)->NID {
    let ITE { i, t, e } = ite;
    let v = ite.top_vid();
    let (hi_i, lo_i) = if v == i.vid() { self.tup(i) } else { (i, i) };
    let (hi_t, lo_t) = if v == t.vid() { self.tup(t) } else { (t, t) };
    let (hi_e, lo_e) = if v == e.vid() { self.tup(e) } else { (e, e) };
    let hi = self.ite_local(hi_i, hi_t, hi_e);
    let lo = self.ite_local(lo_i, lo_t, lo_e);
    match ITE::norm(NID::from_vid(v), hi, lo) {
      Norm::Nid(n) => n,
      Norm::Ite(ite2) => self.swarm.vhl_to_nid(ite2.0.i.vid(), ite2.0.t, ite2.0.e),
      Norm::Not(ite2) => !self.swarm.vhl_to_nid(ite2.0.i.vid(), ite2.0.t, ite2.0.e) }}


  /// swap input variables x and y within bdd n
  pub fn swap(&mut self, n:NID, x:VID, y:VID)-> NID {
    if x.is_below(&y) { return self.swap(n,y,x) }
    /*
        x ____                        x'____
        :     \                       :     \
        y __    y __      =>          y'__    y'__
        :   \    :  \                 :   \    :   \
        ll   lh  hl  hh               ll   hl  lh   hh
     */
    let (xlo, xhi) = (self.when_lo(x,n), self.when_hi(x,n));
    let (xlo_ylo, xlo_yhi) = (self.when_lo(y,xlo), self.when_hi(y,xlo));
    let (xhi_ylo, xhi_yhi) = (self.when_lo(y,xhi), self.when_hi(y,xhi));
    let lo = self.ite(NID::from_vid(x), xlo_ylo, xhi_ylo);
    let hi = self.ite(NID::from_vid(y), xlo_yhi, xhi_yhi);
    self.ite(NID::from_vid(x), lo, hi) }

  pub fn node_count(&self, n:NID)->usize {
    let mut c = 0; self.walk_dn(n, &mut |_,_,_,_| c+=1); c }

  // Add solution_count method
  pub fn solution_count(&mut self, n: NID) -> u64 {
    if n.is_const() {
      return if n == I { 1 } else { 0 };
    }
    let mut counts = std::collections::HashMap::new();
    self.walk_up(n, &mut |nid, vid, hi, lo| {
      let level = vid.var_ix();
      let hi_count =
        if hi.is_const() { if hi == I { 1 << level } else { 0 }}
        else {
          let hi_level = hi.vid().var_ix();
          counts[&hi] << ((level-1) - hi_level)};
      let lo_count = if lo.is_const() {
        if lo == I { 1 << level } else { 0 }}
        else {
          let lo_level = lo.vid().var_ix();
          counts[&lo] << ((level-1) - lo_level)};
      counts.insert(nid, hi_count + lo_count);});
    counts[&n]}

  /// Existentially quantify out all variables in `vars`: exists vars. n
  /// `vars` can hold real and virtual variables.
  pub fn exists(&mut self, n: NID, vars: &[VID]) -> NID {
    if n.is_const() || vars.is_empty() { return n; }
    let var_set: fxhash::FxHashSet<VID> = vars.iter().copied().collect();
    // the bottom-most quantified variable, by depth order (works for Var and Vir).
    // A node whose variable is below it cannot contain a quantified variable.
    let bot = vars.iter().copied().reduce(crate::vid::botmost).unwrap();
    let mut cache = fxhash::FxHashMap::default();
    self.exists_aux(n, &var_set, bot, &mut cache) }

  fn exists_aux(&mut self, n: NID, vars: &fxhash::FxHashSet<VID>, bot: VID,
                cache: &mut fxhash::FxHashMap<NID, NID>) -> NID {
    if n.is_const() { return n; }
    let v = n.vid();
    if v.is_below(&bot) { return n; }
    if let Some(&r) = cache.get(&n) { return r; }
    let (hi, lo) = self.tup(n);
    let hi_q = self.exists_aux(hi, vars, bot, cache);
    let lo_q = self.exists_aux(lo, vars, bot, cache);
    let res = if vars.contains(&v) { self.or(hi_q, lo_q) }
              else { self.ite(NID::from_vid(v), hi_q, lo_q) };
    cache.insert(n, res);
    res }

  /// Universally quantify out all variables in `vars`: forall vars. n = !(exists vars. !n)
  pub fn forall(&mut self, n: NID, vars: &[VID]) -> NID {
    if n.is_const() || vars.is_empty() { return n; }
    !self.exists(!n, vars) }

  /// Count satisfying assignments of `n` over a domain of `num_vars` variables.
  /// Handles both missing top variables and sparse variable subsets (e.g. even/odd
  /// pre/post state variables), without shifting by variable index.
  /// The count is exact. A count above `u64::MAX` gives `u64::MAX`.
  /// If `num_vars` is smaller than the support of `n`, the count is rounded down.
  pub fn sat_count_for_vars(&self, n: NID, num_vars: usize) -> u64 {
    if n == O { return 0; }
    // k = size of the support. Every count below is the probability times 2^k,
    // so each value is an exact integer and (hi+lo)/2 never loses a bit.
    let k = if n.is_const() { 0 } else { self.support(n).len() };
    if k + 1 < 128 {
      let mut cache = fxhash::FxHashMap::default();
      let c: u128 = self.sat_cnt_aux(n, 1u128 << k, &mut cache);
      scale_count(c, 128 - c.leading_zeros() as usize, k, num_vars, |c, sh| (c >> sh) as u64, |c| c as u64) }
    else {
      let mut cache = fxhash::FxHashMap::default();
      let c: BigCount = self.sat_cnt_aux(n, BigCount::pow2(k), &mut cache);
      let bits = c.bits();
      scale_count(c, bits, k, num_vars, |c, sh| c.shr(sh).low_u64(), |c| c.low_u64()) }}

  fn sat_cnt_aux<C: SatCount>(&self, n: NID, full: C, cache: &mut fxhash::FxHashMap<NID, C>) -> C {
    if n == O { return C::zero(); }
    if n == I { return full; }
    if n.is_inv() { let c = self.sat_cnt_aux(!n, full.clone(), cache); return full.sub(&c); }
    if let Some(c) = cache.get(&n) { return c.clone(); }
    let (hi, lo) = self.tup(n);
    let ch = self.sat_cnt_aux(hi, full.clone(), cache);
    let cl = self.sat_cnt_aux(lo, full, cache);
    let c = ch.add(&cl).half();
    cache.insert(n, c.clone());
    c }

  /// return supports for all nids in the list and all their descendents.
  /// used in reorder_by_force()
  pub fn all_supports(&self, nids:&[NID])->HashMap<NID,HashSet<VID>> {
    let mut res = HashMap::new();
    res.insert(O, HashSet::new());
    self.walk_up_each(nids, &mut |nid, vid, hi, lo| {
      let mut set = HashSet::new();
      if !nid.is_const() {
        let hi_set = res.get(&hi.raw()).unwrap();
        set.extend(hi_set.iter());
        let lo_set = res.get(&lo.raw()).unwrap();
        set.extend(lo_set.iter());
        set.insert(vid); }
      res.insert(nid.raw(), set); });
    res }

  /// return the set of variables associated with a node
  pub fn support(&self, n:NID)->HashSet<VID> {
    let mut res = HashSet::new();
    self.walk_dn(n, &mut |_,v,_,_| { res.insert(v); });
    res.remove(&VID::top());
    res.remove(&VID::nov());
    res }


  /// helper for truth table builder
  fn tt_aux(&mut self, res:&mut Vec<u8>, n:NID, i:usize, level:u32) {
    if level == 0 { match n {
      O => {} // res[i] = 0; but this is already the case.
      I => { res[i] = 1; }
      x => panic!("expected a leaf nid, got {}", x) }}
    else {
      let v = VID::var(level-1);
      let lo = self.when_lo(v,n); self.tt_aux(res, lo, i*2, level-1);
      let hi = self.when_hi(v,n); self.tt_aux(res, hi, i*2+1, level-1); }}

  /// Truth table. Could have been `Vec<bool>` but this is mostly for testing
  /// and the literals are much smaller when you type `1` and `0` instead of
  /// `true` and `false`.
  pub fn tt(&mut self, n0:NID, num_vars:u32)->Vec<u8> {
    // !! once the high vars are at the top, we can compare to nid.vid().u() and count down instead of up
    if !n0.vid().is_var() { todo!("tt only works for actual variables. got {:?}", n0); }
    if num_vars > 16 { panic!("refusing to generate a truth table of 2^{} bytes", num_vars) }
    if num_vars == 0 { panic!("num_vars should be > 0")}
    let mut res = vec![0;(1 << num_vars) as usize];
    self.tt_aux(&mut res, n0, 0, num_vars);
    res }

  pub fn get_stats(&mut self)->(u64, u64) {
    self.swarm.get_stats();
    let tests = wip::COUNT_CACHE_TESTS.with(|c| *c.borrow());
    let hits = wip::COUNT_CACHE_HITS.with(|c| *c.borrow());
    (tests, hits)}

  /// Converts the BDD to a scaffold representation.
  /// Walks the BDD bottom-up and maps each NID to an XID using the provided scaffold.
  /// Returns a Vec<NID> corresponding to the input NIDs.
  pub fn copy_to_scaffold(&mut self, scaffold: &mut crate::swap::VhlScaffold, nids: &[NID]) -> Vec<NID> {
    use std::collections::HashMap;
    let mut res = Vec::new();
    let mut n2n: HashMap<NID, NID> = HashMap::new();
    n2n.insert(I, crate::nid::I);
    n2n.insert(O, crate::nid::O);
    for &nid in nids {
      self.walk_up(nid, &mut |nid, v, h, l| {
        let hi:NID = n2n[&h];
        let lo:NID = n2n[&l];
        n2n.insert(nid, scaffold.add(v, hi, lo, false)); });
      // add an external reference to prevent garbage collection, and remember the mapping
      let (v, hi, lo) = self.get_vhl(nid);
      res.push(scaffold.add(v, n2n[&hi], n2n[&lo], true)); }
    res }

  /// Reorder the BDD.
  /// vids: must be provided as a permutation of all variables from index 0 up to the top variable.
  /// nids: list of external node references.
  /// gc: if true, clear internal caches after reordering.
  pub fn reorder(&mut self, vids: &[VID], nids: &[NID], gc: bool) -> Vec<NID> {
    use std::collections::HashSet;
    // Determine the top variable (using var_ix as proxy)
    let max_vid = vids.iter().max_by_key(|v| v.var_ix()).expect("no vids provided");
    let expected_count = max_vid.var_ix() + 1;
    let unique_vids: HashSet<_> = vids.iter().cloned().collect();
    if unique_vids.len() != expected_count {
      panic!("BddBase::reorder: vids should be a complete permutation up to the top vid"); }
    // Copy the current BDD to a scaffold.
    let mut scaffold = crate::swap::VhlScaffold::new();
    for i in 0..=max_vid.var_ix() { scaffold.push(VID::var(i as u32)); }
    let scaffold_nids = self.copy_to_scaffold(&mut scaffold, nids);
    // Create one group per vid.
    let groups: Vec<HashSet<VID>> = vids.iter().map(|&v| {
        let mut group = HashSet::new(); group.insert(v); group
    }).collect();
    scaffold.regroup(groups);
    if gc { self.reset(); }
    scaffold.copy_to_bdd(self, &scaffold_nids)}

  /// use the FORCE algorithm to reorder the BDD
  /// FORCE: A Fast and Easy-To-Implement Variable-Ordering Heuristic
  /// Fadi A. Aloul, Igor L. Markov, Karem A. Sakallah
  /// Department of Electrical Engineering and Computer Science
  /// University of Michigan
  /// https://web.eecs.umich.edu/~imarkov/pubs/conf/glsvlsi03-force.pdf
  pub fn reorder_by_force(&mut self, nids: &[NID], gc: bool) -> (Vec<NID>, Vec<VID>) {

    // build the co-occurrence matrix
    let matrix = {
      let mut mtx: HashMap<VID, HashMap<VID, f64>> = HashMap::new();
      let all_supports = self.all_supports(nids);
      for (_, support) in &all_supports {
          for &vid1 in support {
              for &vid2 in support {
                  if vid1.is_below(&vid2) {
                      let entry = mtx.entry(vid1).or_default();
                      *entry.entry(vid2).or_insert(0.0) += 1.0; }}}}
      mtx };

    // find the topmost used variable:
    let mut max_vid = VID::var(0); // Initialize with a default value
    for &nid in nids { let v = nid.vid(); if v.var_ix() > max_vid.var_ix() { max_vid = v; }}

    // the current order is just x0..max_vid:
    let mut vids: Vec<VID> = (0..=max_vid.var_ix()).map(|i| VID::var(i as u32)).collect();

    // we position them in a 1d continuous space:
    let mut positions: HashMap<VID, f64> = vids.iter().map(|&v| (v, v.var_ix() as f64)).collect();

    // Force-directed placement (simplified version)
    let iterations = 50;
    let repulsion_strength = 10.0;
    let attraction_strength = 1.0;

    for _i in 0..iterations {
      let mut forces: HashMap<VID, f64> = HashMap::new();

      for (i, &vid1) in vids.iter().enumerate() {
        for &vid2 in vids.iter().skip(i+1) {
          let dist = positions[&vid1] - positions[&vid2];
          let repulsion = repulsion_strength / (dist * dist + 0.001); // Avoid division by zero
          let force =
            if let Some(count) = matrix.get(&vid1).and_then(|m| m.get(&vid2)) {
              attraction_strength * count - repulsion }
            else { -repulsion }; // Only repulsion if no co-occurrence
          // Newton's third law (equal and opposite reactions)
          *forces.entry(vid1).or_insert(0.0) += force;
          *forces.entry(vid2).or_insert(0.0) -= force; }}

        // Update positions
        for &vid in &vids {
            positions.entry(vid).and_modify(|p| *p += forces[&vid] * 0.1); }}

    // 5. Create the new VID order based on positions
    vids.sort_by(|&a, &b| positions[&a].partial_cmp(&positions[&b]).unwrap());

    // 6. Reorder the BDD using your existing reorder function
    let new_nids = self.reorder(&vids, nids, gc);
    (new_nids, vids)}

}

impl Default for BddBase { fn default() -> Self { Self::new() }}


impl Base for BddBase {

  fn new()->BddBase {
    BddBase{swarm: BddSwarm::new(),
      direct_ite:false, ite_cache:fxhash::FxHashMap::default()}}

  /// nid of y when x is high
  fn when_hi(&mut self, x:VID, y:NID)->NID {
    if y.is_fun() {
      if let Some(f) = y.to_fun() {
        if let Some(pos) = f.var_position(x) {
          let reduced = f.when(pos, true);
          let (ar, vs) = f.vars();
          let mut new_vars: Vec<u32> = vs[..ar as usize].to_vec();
          new_vars.remove(pos as usize);
          let result = crate::tbl::nidfun_to_nid(&reduced, &new_vars);
          return if y.is_inv() { !result } else { result };
        } else { return y; }}}
    let yv = y.vid();
    match x.cmp_depth(&yv) {
      VidOrdering::Level => self.tup(y).0,  // x ∧ if(x,th,_) → th
      VidOrdering::Above => y,              // y independent of x, so no change. includes yv = I
      VidOrdering::Below => {               // y may depend on x, so recurse.
        let (yt, ye) = self.tup(y);
        let (th,el) = (self.when_hi(x,yt), self.when_hi(x,ye));
        self.ite(NID::from_vid(yv), th, el) }}}

  /// nid of y when x is low
  fn when_lo(&mut self, x:VID, y:NID)->NID {
    if y.is_fun() {
      if let Some(f) = y.to_fun() {
        if let Some(pos) = f.var_position(x) {
          let reduced = f.when(pos, false);
          let (ar, vs) = f.vars();
          let mut new_vars: Vec<u32> = vs[..ar as usize].to_vec();
          new_vars.remove(pos as usize);
          let result = crate::tbl::nidfun_to_nid(&reduced, &new_vars);
          return if y.is_inv() { !result } else { result };
        } else { return y; }}}
    let yv = y.vid();
    match x.cmp_depth(&yv) {
      VidOrdering::Level => self.tup(y).1,  // ¬x ∧ if(x,_,el) → el
      VidOrdering::Above => y,              // y independent of x, so no change. includes yv = I
      VidOrdering::Below => {               // y may depend on x, so recurse.
        let (yt, ye) = self.tup(y);
        let (th,el) = (self.when_lo(x,yt), self.when_lo(x,ye));
        self.ite(NID::from_vid(yv), th, el) }}}

  fn and(&mut self, x:NID, y:NID)->NID { self.ite(x, y, O) }
  fn xor(&mut self, x:NID, y:NID)->NID { self.ite(x, !y, y) }
  fn  or(&mut self, x:NID, y:NID)->NID { self.ite(x, I, y) }
  fn ite(&mut self, i:NID, t:NID, e:NID)->NID { self.ite(i, t, e) }

  /// replace var v with n in ctx
  fn sub(&mut self, v:VID, n:NID, ctx:NID)->NID {
    if ctx.might_depend_on(v) {
      let (zt,ze) = self.tup(ctx); let zv = ctx.vid();
      if v==zv { self.ite(n, zt, ze) }
      else {
        let th = self.sub(v, n, zt);
        let el = self.sub(v, n, ze);
        self.ite(NID::from_vid(zv), th, el) }}
    else { ctx }}

  fn _eval_aux(&mut self, n:NID, kv:&HashMap<VID, NID>, cache:&mut HashMap<NID,NID>)->NID {
    if n.is_const() { n }
    else if n.is_vid() { if let Some(&nid) = kv.get(&n.vid()) { nid.inv_if(n.is_inv()) } else { n } }
    else if let Some(&nid) = cache.get(&n.raw()) { nid.inv_if(n.is_inv()) }
    else {
      let (v, hi, lo) = self.get_vhl(n.raw());
      let hi_val = self._eval_aux(hi, kv, cache);
      let lo_val = self._eval_aux(lo, kv, cache);
      let branch = if let Some(&nid) = kv.get(&v) { nid } else { NID::from_vid(v) };
      let mut res = self.ite(branch, hi_val, lo_val);
      cache.insert(n.raw(), res);
      if n.is_inv() { res = !res }
      res }}

  // generate dot file (graphviz)
  fn dot(&self, n:NID, wr: &mut dyn std::fmt::Write) {
    macro_rules! w { ($x:expr $(,$xs:expr)*) => { writeln!(wr, $x $(,$xs)*).unwrap() }}
    macro_rules! we { ($src:expr, $dst:expr) => {
      w!("  \"{}\"->\"{}\"{}",$src, $dst,
        (if $dst.is_inv() & !$dst.is_const() { "[arrowhead=dot]" } else {""})) }}
    w!("digraph bdd {{");
    w!("  bgcolor=\"#3399cc\"; pad=0.225");
    w!("  node[shape=circle, style=filled, fillcolor=\"#bbbbbb\", fontname=calibri]");
    w!("  edge[arrowhead=none]");
    w!("  subgraph head {{ h1[shape=plaintext, fillcolor=none, label=\"BDD\"] }}");
    w!("  I[label=⊤, shape=square, fillcolor=white]");
    w!("  O[label=⊥, shape=square, fontcolor=white, fillcolor=\"#333333\"]");
    if n.is_inv() {
      w!("hook[label=\"\",shape=plain,style=invis]; hook->{}:n[arrowhead=dot,penwidth=0,minlen=0,constraint=false]", n); }
    self.walk_dn(n, &mut |n,_,_,_| w!("  \"{}\"[label=\"{}\"];", n, n.vid()));
    w!("edge[style=solid];");
    self.walk_dn(n, &mut |n,_,t,_| we!(n, t));
    w!("edge[style=dashed];");
    self.walk_dn(n, &mut |n,_,_,e| we!(n, e));
    w!("}}"); }

  fn init_stats(&mut self) {
    wip::COUNT_CACHE_TESTS.with(|c| c.replace(0));
    wip::COUNT_CACHE_HITS.with(|c| c.replace(0)); }

  fn print_stats(&mut self) {
    let (tests, hits) = self. get_stats();
    println!("Cache stats: {hits} hits / {tests} tests ({:.1}%).",
      (hits as f64/tests as f64) * 100.0); }

  fn solution_set(&self, n: NID, nvars: usize)->HashSet<Reg> {
    self.solutions_pad(n, nvars).collect() }}



include!("test-bdd.rs");
include!("bdd/bdd-json.rs");

/// exact counter used by `BddBase::sat_count_for_vars`.
trait SatCount: Clone {
  fn zero()->Self;
  fn add(&self, o:&Self)->Self;
  fn sub(&self, o:&Self)->Self;
  fn half(&self)->Self; }

impl SatCount for u128 {
  fn zero()->Self { 0 }
  fn add(&self, o:&Self)->Self { self + o }
  fn sub(&self, o:&Self)->Self { self - o }
  fn half(&self)->Self { self >> 1 }}

/// little-endian unsigned big integer for counts with more than 126 support variables.
#[derive(Clone, Debug, PartialEq)]
struct BigCount(Vec<u64>);

impl BigCount {
  fn pow2(k:usize)->Self { let mut v = vec![0u64; k/64 + 1]; v[k/64] = 1 << (k%64); BigCount(v) }
  fn bits(&self)->usize {
    for i in (0..self.0.len()).rev() {
      if self.0[i] != 0 { return i*64 + 64 - self.0[i].leading_zeros() as usize }}
    0 }
  fn low_u64(&self)->u64 { self.0.first().copied().unwrap_or(0) }
  fn shr(&self, sh:usize)->Self {
    let (w, b) = (sh/64, sh%64);
    let n = self.0.len();
    let mut v = vec![0u64; n];
    for i in w..n {
      let mut x = self.0[i] >> b;
      if b > 0 && i+1 < n { x |= self.0[i+1] << (64-b) }
      v[i-w] = x }
    BigCount(v) }}

impl SatCount for BigCount {
  fn zero()->Self { BigCount(vec![]) }
  fn add(&self, o:&Self)->Self {
    let n = self.0.len().max(o.0.len());
    let mut v = Vec::with_capacity(n+1); let mut carry = false;
    for i in 0..n {
      let (a, b) = (self.0.get(i).copied().unwrap_or(0), o.0.get(i).copied().unwrap_or(0));
      let (s1, c1) = a.overflowing_add(b);
      let (s2, c2) = s1.overflowing_add(carry as u64);
      v.push(s2); carry = c1 || c2 }
    if carry { v.push(1) }
    BigCount(v) }
  /// caller makes sure that self >= o
  fn sub(&self, o:&Self)->Self {
    let mut v = Vec::with_capacity(self.0.len()); let mut borrow = false;
    for i in 0..self.0.len() {
      let (a, b) = (self.0[i], o.0.get(i).copied().unwrap_or(0));
      let (d1, b1) = a.overflowing_sub(b);
      let (d2, b2) = d1.overflowing_sub(borrow as u64);
      v.push(d2); borrow = b1 || b2 }
    debug_assert!(!borrow, "BigCount::sub underflow");
    BigCount(v) }
  fn half(&self)->Self { self.shr(1) }}

/// convert an exact count `c` (with `bits` significant bits) over `k` variables
/// to a count over `num_vars` variables, saturated to u64.
fn scale_count<C>(c:C, bits:usize, k:usize, num_vars:usize,
                  shr:impl Fn(C,usize)->u64, low:impl Fn(C)->u64)->u64 {
  if bits == 0 { return 0 }
  if num_vars >= k {
    let sh = num_vars - k;
    if bits + sh > 64 { u64::MAX } else { low(c) << sh }}
  else {
    let sh = k - num_vars;
    if bits > 64 + sh { u64::MAX } else { shr(c, sh) }}}

#[cfg(test)]
mod sat_count_tests {
  use super::*;
  #[test] fn big_count_ops() {
    let a = BigCount::pow2(130);
    assert_eq!(a.bits(), 131);
    let one = BigCount::pow2(0);
    let b = a.sub(&one); // 2^130 - 1
    assert_eq!(b.bits(), 130);
    assert_eq!(b.low_u64(), u64::MAX);
    assert_eq!(b.add(&one), a);
    assert_eq!(a.half().bits(), 130);
    assert_eq!(a.shr(130).low_u64(), 1);
    assert_eq!(b.shr(70).low_u64(), (1u64 << 60) - 1); }}
