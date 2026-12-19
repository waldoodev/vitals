"""Fine, must NOT be called stuck: a local web server that waits for
visitors (agents start dev servers like this all the time)."""
import http.server

server = http.server.HTTPServer(("127.0.0.1", 0), http.server.SimpleHTTPRequestHandler)
print(f"serving on http://127.0.0.1:{server.server_port}", flush=True)
server.serve_forever()
