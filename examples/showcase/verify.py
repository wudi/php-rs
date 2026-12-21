"""Exercise the public gateway, framework queries, cross-case totals and Redis cache."""

import collections
import json
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

base = (sys.argv[1] if len(sys.argv) > 1 else "https://examples.php-rs.com").rstrip("/")
han = re.compile(r"[\u3400-\u9fff\uf900-\ufaff\U00020000-\U000323af]")


def request(path, status=200, method="GET", payload=None):
    req = urllib.request.Request(base + path, method=method)
    if payload is not None:
        req.add_header("Content-Type", "application/json")
        req.data = json.dumps(payload).encode()
    try:
        response = urllib.request.urlopen(req, timeout=20)
    except urllib.error.HTTPError as exc:
        response = exc
    with response:
        assert response.status == status, (path, response.status, status)
        if status != 200:
            return
        if path.startswith("/grafana/"):
            return json.load(response)
        if path.startswith("/api/"):
            assert response.headers["X-Runtime"] == "php-rs", path
            assert response.headers.get_content_type() == "application/json", path
            data = json.load(response)
            assert data["engine"] == "php-rs", path
            assert not han.search(json.dumps(data, ensure_ascii=False)), path
            return data
        body = response.read()
        assert not han.search(body.decode("utf-8")), path
        if path.startswith("/projects/"):
            assert response.headers["X-Runtime"] == "php-rs", path
            assert response.headers.get_content_type() == "text/html", path
        if response.headers.get_content_type() == "text/html":
            assert b'<html lang="en">' in body, path
        return body


def monitoring():
    dto = "/grafana/apis/dashboard.grafana.app/v2/namespaces/default/dashboards/php-rs/dto"
    board = request(dto)
    access = board["access"]
    assert all(access[key] is False for key in ("canSave", "canAdmin", "canDelete", "canEdit"))
    assert not any(access["annotationsPermissions"]["dashboard"].values())
    assert board["spec"]["editable"] is False
    for path in ("/metrics", "/process-metrics", "/grafana/login", "/grafana/api/admin/settings",
                 "/grafana/api/datasources", "/grafana/api/datasources/proxy/uid/prometheus/api/v1/status/config"):
        request(path, 404)
    for method, path in (("POST", "/api/dashboards/db"), ("POST", "/api/annotations"),
                         ("POST", "/api/datasources"), ("PUT", "/api/datasources/uid/test"),
                         ("PATCH", "/api/org"), ("DELETE", "/api/dashboards/uid/test"),
                         ("POST", "/login"), ("POST", "/api/user/stars/dashboard/uid/php-rs")):
        request("/grafana" + path, 405, method, {})

    # Verify the provisioned panel queries, including series that can legitimately be zero.
    expressions = []
    for panel in board["spec"]["elements"].values():
        for target in panel["spec"]["data"]["spec"]["queries"]:
            query = target["spec"]["query"]
            assert query["datasource"]["name"] == "prometheus"
            expressions.append(query["spec"]["expr"])
    metrics = sorted(set(re.findall(r"\bphprs_\w+", " ".join(expressions))))
    assert not any("phpfpm_" in expr for expr in expressions)
    required = {"phprs_runtime_vm_completed_total", "phprs_runtime_compiled_cache_hits_total",
                "phprs_runtime_gc_pause_seconds_bucket", "phprs_runtime_fibers_started_total",
                "phprs_runtime_process_resident_memory_bytes", "phprs_request_duration_seconds_bucket",
                "phprs_responses_by_status_total"}
    assert required.issubset(metrics), metrics

    def query_values(expressions):
        queries = [{"refId": f"Q{i}", "datasource": {"type": "prometheus", "uid": "prometheus"},
                    "expr": expr, "instant": True, "range": False} for i, expr in enumerate(expressions)]
        results = request("/grafana/api/ds/query", 200, "POST",
                          {"from": "now-5m", "to": "now", "queries": queries})["results"]
        for query in queries:
            result = results[query["refId"]]
            assert result["status"] == 200, (query["expr"], result)
            # Grafana can return an empty frame until a rate has two samples.
            frames = (frame["data"]["values"] for frame in result.get("frames", []))
            yield [values[1][-1] for values in frames if len(values) >= 2 and values[1]]

    # Allow a new server to receive traffic and publish two samples for rate().
    for _ in range(15):
        values = dict(zip(metrics, query_values(metrics)))
        if all(values.values()) and all(values[key][0] > 0 for key in
                ("phprs_runtime_vm_completed_total", "phprs_runtime_compiled_cache_hits_total",
                 "phprs_runtime_process_resident_memory_bytes")):
            if all(query_values(expressions)):
                print("Grafana read-only permissions, gateway rules and", len(metrics), "live metrics passed")
                return
        time.sleep(2)
    raise AssertionError(values)


def example(name, count, column):
    assert b'/app.js' in request(f"/{name}/")
    assert b"<svg" in request(f"/icons/{name}.svg")
    path = "/api/" + name
    full = request(path + "?fresh=1")
    assert full["demo"] == name and full["version"] and full["cache"] == "REFRESH"
    assert len(full["rows"]) == count and len(full["filters"]) == 3, name
    for value in [""] + full["filters"]:
        url = path + "?filter=" + urllib.parse.quote(value)
        first = request(url + "&fresh=1")
        second = request(url)
        assert first["cache"] == "REFRESH" and second["cache"] == "HIT", (name, value)
        assert 0 <= second["ttl"] <= 60 and second["elapsed_ms"] >= 0
        assert first["rows"] == second["rows"] and second["filter"] == value
        expected = [row for row in full["rows"] if not value or category(row, column) == value]
        if name == "redis":
            expected = [dict(row, rank=i + 1) for i, row in enumerate(expected)]
        assert expected and expected == second["rows"], (name, value, len(expected), len(second["rows"]))
        project = f"/projects/{name}/"
        page = request(project + ("?filter=" + urllib.parse.quote(value) if value else ""))
        assert f'href="/{name}/">Inspect data'.encode() in page
        assert b"/app.js" not in page
        if name == "wordpress":
            assert page.count(b"<article>") == len(expected)
            for post in expected:
                assert post["title"].encode() in page
            if not value:
                links = re.findall(rb'class="read" href="(\?post=\d+)"', page)
                assert len(set(links)) == len(expected)
                for link, post in zip(links, expected):
                    story = request(project + link.decode())
                    assert post["body"].encode() in story and story.count(b"<article>") == 1
        else:
            assert page.count(b"<tr>") == len(expected) + 1
            assert str(next(iter(expected[0].values()))).encode() in page
    request(path + "?filter=invalid", 400)
    print(name, full["version"], count, "rows, all filters and cache checks passed")
    return full["rows"]


def category(row, column):
    if column == "product_category":
        return products[row["product"]]["category"]
    return row[column]


home = request("/")
assert b"/app.js" in home and b'href="/grafana/"' in home
assert b"/app.js" in request("/runtime/")
for asset in ["chip.svg", "style.css", "project.css", "app.js", "mark.svg"]:
    assert len(request("/" + asset)) > 100
runtime = request("/api/runtime")
assert runtime["mysql"] and runtime["redis"] and runtime["build"].startswith("php-rs ")
assert {"pdo_mysql", "mysqli", "redis"}.issubset(runtime["extensions"])
print(runtime["build"], "MySQL", runtime["mysql"], "Redis", runtime["redis"])
request("/api/missing", 404)
request("/api/laravel", 405, "POST")
request("/wp-admin/", 404)
request("/projects/wordpress/wp-admin/", 404)
request("/projects/wordpress/?post=999999", 404)
request("/src/seed.php", 404)

inventory = example("yii", 18, "category")
products = {row["product"]: row for row in inventory}
assert inventory == sorted(inventory, key=lambda item: int(item["stock"]))
orders = example("laravel", 96, "status")
sales = collections.Counter()
deliveries = collections.Counter()
for order in orders:
    quantity = int(order["quantity"])
    product = order["product"]
    assert int(products[product]["price"][1:]) * quantity == int(order["total"][1:])
    sales[product] += quantity
    if order["status"] == "Delivered":
        deliveries[order["destination"]] += 1

ranking = example("redis", 18, "product_category")
assert {row["product"]: row["units_sold"] for row in ranking} == sales
assert [row["units_sold"] for row in ranking] == sorted(sales.values(), reverse=True)
shipping = example("symfony", 17, "carrier")
for row in shipping:
    deliveries[row["destination"]] -= int(row["deliveries"])
    assert 0 < float(row["avg_hours"]) <= int(row["max_hours"])
assert not any(deliveries.values())

workshops = example("codeigniter", 18, "level")
for row in workshops:
    assert int(row["capacity"]) == int(row["enrolled"]) + row["spots_left"]
posts = example("wordpress", 9, "topic")
assert all(len(post["body"]) > 20 for post in posts)
monitoring()
print("All example checks passed.")
