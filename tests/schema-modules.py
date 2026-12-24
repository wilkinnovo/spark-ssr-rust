"""Ordered schema modules, diagnostics and portable build parity."""
from pathlib import Path
import tempfile, subprocess, os
ns = {"__file__": str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0], ns)
server, call, engine = ns["server"], ns["call"], ns["ENGINE"]
with tempfile.TemporaryDirectory() as d:
    root = Path(d)
    (root / "pages").mkdir()
    (root / "queries").mkdir()
    (root / "components").mkdir()
    (root / "components/product.html").write_text("<p>{product.name}</p>")
    (root / "schema").mkdir()
    (root / "spark.json").write_text('{"db":"sqlite://./data.db"}')
    (root / "schema.sql").write_text(
        "CREATE TABLE IF NOT EXISTS products(id INTEGER PRIMARY KEY, name TEXT);")
    (root / "schema/10-products.sql").write_text(
        "INSERT OR IGNORE INTO products VALUES(1,'Spark');")
    (root / "schema/20-view.sql").write_text(
        "CREATE VIEW IF NOT EXISTS visible_products AS SELECT * FROM products;")
    query = root / "queries/products.sql"
    query.write_text("SELECT * FROM visible_products")
    (root / "queries/add-product.sql").write_text(
        "INSERT INTO products(name) VALUES(:body.name)")
    (root / "pages/index.html").write_text(
        '<template\n each="product in products"\n key="product.id"\n>'
        '<article\n import="/components/product.html"\n product="{product}"></article></template>'
        '<spark-ssr>\nGET /api/products -> products = ./queries/products.sql\nPOST /api/products/add -> ./queries/add-product.sql\n</spark-ssr>')
    for _ in range(2):
        with server(root) as host:
            assert "<p>Spark</p>" in call(host, "GET", "/")[2]
            assert call(host, "GET", "/api/products")[0] == 200
            assert call(host, "POST", "/api/products/add", {"name": "Native"})[0] == 303
            assert "<p>Native</p>" in call(host, "GET", "/")[2]
    denied = subprocess.run([engine, "db", "push", "--force", root],
                            capture_output=True, text=True)
    assert denied.returncode != 0 and "authored schema" in denied.stderr
    subprocess.run([engine, "bundle", root], check=True)
    deploy = root / "deploy"; deploy.mkdir()
    (root / "dist-spark-ssr").rename(deploy / "spark")
    with subprocess.Popen([deploy / "spark"], cwd=deploy,
                          env=dict(os.environ, PORT="0"),
                          stdout=subprocess.PIPE, text=True) as child:
        try:
            line = child.stdout.readline()
            assert line.startswith("Spark SSR HTML: "), line
            host = line.rsplit("/", 1)[-1].strip()
            assert "<p>Spark</p>" in call(host, "GET", "/")[2]
        finally:
            child.terminate(); child.wait(timeout=10)
    query.write_text("SELECT nonexistent_column FROM visible_products")
    failed = subprocess.run([engine, "start", root], capture_output=True, text=True)
    assert failed.returncode and "queries/products.sql" in failed.stderr and "binding products" in failed.stderr
print("Ordered schema modules, multiline templates, portable build and named SQL diagnostics passed.")
