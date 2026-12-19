//! Tests for the `radical` DIMACS command-line front end.
//! Exit codes follow the SAT competition: 10 SAT, 20 UNSAT, 0 UNKNOWN.

use std::path::PathBuf;
use std::process::{Command, Output};

fn cnf_file(name: &str, text: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!("radical-cli-test-{}", std::process::id()));
  std::fs::create_dir_all(&dir).unwrap();
  let path = dir.join(name);
  std::fs::write(&path, text).unwrap();
  path }

fn run(args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_radical")).args(args).output().unwrap() }

fn stdout(o: &Output) -> String { String::from_utf8_lossy(&o.stdout).into_owned() }
fn stderr(o: &Output) -> String { String::from_utf8_lossy(&o.stderr).into_owned() }

#[test]
fn sat_prints_model_and_exits_10() {
  let p = cnf_file("sat.cnf", "p cnf 2 2\n1 0\n-1 -2 0\n");
  let o = run(&[p.to_str().unwrap()]);
  assert_eq!(o.status.code(), Some(10));
  let out = stdout(&o);
  assert!(out.contains("s SATISFIABLE"), "{out}");
  assert!(out.contains("v 1 -2 0"), "{out}"); }

#[test]
fn unsat_exits_20() {
  let p = cnf_file("unsat.cnf", "p cnf 1 2\n1 0\n-1 0\n");
  let o = run(&[p.to_str().unwrap()]);
  assert_eq!(o.status.code(), Some(20));
  assert!(stdout(&o).contains("s UNSATISFIABLE")); }

#[test]
fn conflict_limit_exits_0_with_unknown() {
  let (np, nh) = (7, 6);
  let v = |p: i32, h: i32| p * nh + h + 1;
  let mut text = String::new();
  for p in 0..np {
    for h in 0..nh { text += &format!("{} ", v(p, h)); }
    text += "0\n"; }
  for h in 0..nh { for a in 0..np { for b in (a + 1)..np {
    text += &format!("-{} -{} 0\n", v(a, h), v(b, h)); }}}
  let p = cnf_file("php.cnf", &text);
  let o = run(&["--conflict-limit=1", p.to_str().unwrap()]);
  assert_eq!(o.status.code(), Some(0));
  assert!(stdout(&o).contains("s UNKNOWN")); }

#[test]
fn bad_literal_is_an_error_not_a_panic() {
  let p = cnf_file("bad.cnf", "p cnf 2 1\n1 two 0\n");
  let o = run(&[p.to_str().unwrap()]);
  assert_eq!(o.status.code(), Some(1));
  let err = stderr(&o);
  assert!(err.contains("line 2") && err.contains("two"), "{err}");
  assert!(!err.contains("panicked"), "{err}"); }

#[test]
fn literal_past_header_is_an_error() {
  let p = cnf_file("big.cnf", "p cnf 1 1\n2000000000 0\n");
  let o = run(&[p.to_str().unwrap()]);
  assert_eq!(o.status.code(), Some(1));
  assert!(!stderr(&o).contains("panicked")); }

#[test]
fn missing_file_and_unknown_option_exit_1() {
  assert_eq!(run(&["/nonexistent/radical-test.cnf"]).status.code(), Some(1));
  assert_eq!(run(&["--bogus"]).status.code(), Some(1));
  assert_eq!(run(&[]).status.code(), Some(1)); }

#[test]
fn help_exits_0() {
  let o = run(&["--help"]);
  assert_eq!(o.status.code(), Some(0));
  assert!(stderr(&o).contains("USAGE")); }
