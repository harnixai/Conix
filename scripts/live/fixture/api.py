"""Project B batch API. Each accepted command commits independently."""
import json
from orders import Store


def execute(filename, lines):
    store = Store(filename)
    try:
        for line in lines:
            request = json.loads(line)
            key = request["id"]
            if request["op"] == "place":
                store.place(key, request["sku"], request["quantity"])
            elif request["op"] == "cancel":
                store.cancel(key)
            else:
                raise ValueError("unknown operation")
            yield {"id": key, "audit": store.audit(key)}
    finally:
        store.db.close()
