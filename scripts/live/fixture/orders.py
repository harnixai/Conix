"""Transactional inventory and order service used by the LIVE sample projects."""
import json
import sqlite3
from pathlib import Path


class Store:
    def __init__(self, filename):
        self.db = sqlite3.connect(filename)
        self.db.execute("pragma foreign_keys=on")
        self.db.executescript("""
            create table if not exists stock(
                sku text primary key, count integer not null check(count >= 0));
            create table if not exists orders(
                id text primary key, sku text references stock,
                quantity integer not null check(quantity > 0));
            create table if not exists ledger(
                event integer primary key, order_id text references orders,
                delta integer not null);
        """)
        with self.db:
            if "cancelled" not in {r[1] for r in self.db.execute("pragma table_info(orders)")}:
                self.db.execute("alter table orders add cancelled integer not null default 0")
        self.policy = json.loads(Path(__file__).with_name("policy.json").read_text())

    def seed(self, sku, count):
        with self.db:
            self.db.execute("insert into stock values (?,?)", (sku, count))

    def balance(self, sku):
        return self.db.execute("select count from stock where sku=?", (sku,)).fetchone()[0]

    def place(self, key, sku, qty):
        if type(qty) is not int or qty <= 0:
            raise ValueError("invalid quantity")
        with self.db:
            changed = self.db.execute(
                "update stock set count=count-? where sku=? and count>=?", (qty, sku, qty))
            if not changed.rowcount:
                raise ValueError("out of stock")
            self.db.execute("insert into orders(id,sku,quantity) values(?,?,?)", (key, sku, qty))
            self.db.execute("insert into ledger(order_id,delta) values(?,?)", (key, -qty))

    def cancel(self, key):
        with self.db:
            changed = self.db.execute(
                "update orders set cancelled=1 where id=? and cancelled=0", (key,))
            row = self.db.execute("select sku,quantity from orders where id=?", (key,)).fetchone()
            if not row:
                raise KeyError(key)
            if not changed.rowcount and self.policy["idempotent"]:
                return False
            if self.policy["restore_stock"]:
                sku, qty = row
                self.db.execute("update stock set count=count+? where sku=?", (qty, sku))
                self.db.execute("insert into ledger(order_id,delta) values(?,?)", (key, qty))
            return True

    def audit(self, key):
        return [r[0] for r in self.db.execute(
            "select delta from ledger where order_id=? order by event", (key,))]
