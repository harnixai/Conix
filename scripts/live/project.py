"""Deterministic source + regression fixtures. Never run model-authored Python."""
import json
import shutil
import subprocess
import sys
from pathlib import Path

TEMPLATES = Path(__file__).with_name("fixture")
INITIAL = {"restore_stock": False, "idempotent": False, "currency": "CNY"}
EXPECTED = dict(INITIAL, restore_stock=True, idempotent=True)


def generate(root, size):
    for name in (["orders.py", "api.py"] if size == "B" else ["orders.py"]):
        shutil.copyfile(TEMPLATES / name, root / name)
    (root / "policy.json").write_text(json.dumps(INITIAL))
    (root / "README.md").write_text(
        "Cancel once, restore stock once. Preserve currency and order history.\n")
    # Separate named regressions make failures attributable to a SKU, quantity and retry count.
    for group in range(4 if size == "A" else 24):
        cases = ["import sqlite3", "import unittest", "from orders import Store", "", "class Orders(unittest.TestCase):"]
        for i in range(20):
            n = group * 20 + i
            stock, amount, repeat = 1 + n * 3, 1 + (n * 17) % (1 + n * 3), n % 4 + 1
            if i % 4 == 1:
                cases.append(f"""
    def test_duplicate_order_{n}(self):
        store = Store(":memory:")
        self.addCleanup(store.db.close)
        store.seed('a', {stock})
        store.seed('b', {amount})
        store.place('first', 'a', {amount})
        with self.assertRaises(sqlite3.IntegrityError):
            store.place('first', 'b', {amount})
        self.assertEqual(store.balance('b'), {amount})
        self.assertEqual(store.audit('first'), [-{amount}])
        self.assertEqual(store.balance('a'), {stock-amount})""")
            elif i % 4 == 2:
                cases.append(f"""
    def test_insufficient_stock_{n}(self):
        store = Store(":memory:")
        self.addCleanup(store.db.close)
        store.seed('a', {stock})
        with self.assertRaises(ValueError):
            store.place('bad', 'a', {stock+amount})
        with self.assertRaises(KeyError):
            store.cancel('bad')
        self.assertEqual(store.balance('a'), {stock})
        self.assertEqual(store.audit('bad'), [])
        store.place('bad', 'a', {stock})""")
            elif i % 4 == 3:
                cases.append(f"""
    def test_interleaved_cancellation_{n}(self):
        store = Store(":memory:")
        self.addCleanup(store.db.close)
        store.seed('a', {stock+amount})
        store.place('first', 'a', {stock})
        store.place('second', 'a', {amount})
        store.cancel('first')
        self.assertEqual(store.balance('a'), {stock})
        self.assertFalse(store.cancel('first'))
        self.assertEqual(store.audit('second'), [-{amount}])
        self.assertEqual(store.balance('a'), {stock})""")
            else:
                cases.append(f"""
    def test_sku_{n}_quantity_{amount}_retries_{repeat}(self):
        store = Store(":memory:")
        self.addCleanup(store.db.close)
        store.seed('sku-{n}', {stock})
        store.place('o', 'sku-{n}', {amount})
        self.assertEqual(store.balance('sku-{n}'), {stock-amount})
        self.assertTrue(store.cancel('o'))
        for _ in range({repeat}):
            self.assertFalse(store.cancel('o'))
        self.assertEqual(store.balance('sku-{n}'), {stock})
        self.assertEqual(store.audit('o'), [-{amount}, {amount}])""")
        (root / f"test_{group:02}.py").write_text("\n".join(cases) + "\n")
    return {"loc": sum(len(p.read_text().splitlines()) for p in root.glob("*.py")),
            "cases": (4 if size == "A" else 24) * 20}


def verify(root, size):
    if json.dumps(json.loads((root / "policy.json").read_text()), sort_keys=True) != json.dumps(EXPECTED, sort_keys=True):
        raise ValueError("policy mismatch")
    for name in ("orders.py", "api.py") if size == "B" else ("orders.py",):
        if (root / name).read_bytes() != (TEMPLATES / name).read_bytes():
            raise ValueError("fixture source mismatch")
    steps = [["-m", "unittest", "discover", "-q"]]
    if size == "B":
        steps.append(["-c", FULL_ACCEPTANCE])
    for step in steps:
        result = subprocess.run([sys.executable, "-B", "-E", *step], cwd=root,
                                capture_output=True, timeout=30)
        if result.returncode:
            raise ValueError("acceptance failed: " + result.stderr.decode()[-400:])
    return {"acceptance": "migration, rollback, reopen, batch" if size == "B" else "stock, retries, ledger"}


FULL_ACCEPTANCE = """
import json, sqlite3, tempfile
from api import execute
from orders import Store
with tempfile.TemporaryDirectory() as temp:
    path = temp + '/shop.db'
    db = sqlite3.connect(path)
    db.executescript('''create table orders(id text primary key, sku text, quantity integer);
                        insert into orders values ('old','sku',2);''')
    db.close()
    s = Store(path)
    s.seed('sku', 8)
    assert s.cancel('old') and s.balance('sku') == 10
    try:
        s.place('old','sku',2)
    except sqlite3.IntegrityError:
        pass
    else:
        raise AssertionError("duplicate order accepted")
    assert s.balance('sku') == 10
    s.db.close()
    cmds = [dict(op='place',id='new',sku='sku',quantity=4),
            dict(op='cancel',id='new'),dict(op='cancel',id='new')]
    assert [r['audit'] for r in execute(path,map(json.dumps,cmds))] == [[-4],[-4,4],[-4,4]]
    s = Store(path)
    assert s.balance('sku') == 10 and not s.cancel('old')
    s.db.close()
"""
