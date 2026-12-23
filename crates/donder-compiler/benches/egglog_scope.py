"""Execute the declarative scalar port against real Donder scope exports."""
from pathlib import Path
import sys
from time import perf_counter
from egglog.bindings import EGraph

rules = Path(__file__).with_name("egglog_scope.egg").read_text()
smoke = """
(let $a (Atom 1))
(let $b (Atom 2))
(let $c (Atom 3))
(Finite $a)
(Finite $b)
(Finite $c)
(let $original (Add (Mul $a $b) (Mul $a $c)))
(let $factored (Mul $a (Add $b $c)))
(let $square (Pow $a (Lit 1073741824)))
(run 20)
(check (= $original $factored))
(check (= $square (Mul $a $a)))
(extract $original)
(extract $square)
"""
def run(label, body):
    start = perf_counter()
    egraph = EGraph()
    outputs = egraph.run_program(*egraph.parse_program(rules + "\n" + body))
    print(label, f"{(perf_counter() - start)*1000:.3f} ms", *map(str, outputs), sep="\n")

run("scalar smoke", smoke)
files = sorted(Path(sys.argv[1]).glob("scope-*.egg"))
if not files:
    raise RuntimeError("no actual Donder scopes exported")
for path in files:
    run(path.name, path.read_text())
print(f"egglog executed {len(files)} actual Donder scopes")
