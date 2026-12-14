// Static fixture host only: API fixtures are explicitly provided by tests.
import http from 'node:http';
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
const web = fileURLToPath(new URL('../../web/', import.meta.url));
const policy = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
const assets = new Map([['/', ['index.html', 'text/html']], ['/app.js', ['app.js', 'text/javascript']], ['/style.css', ['style.css', 'text/css']]]);
http.createServer(async (req, res) => {
  const asset = assets.get(new URL(req.url, 'http://localhost').pathname);
  if (!asset) {res.writeHead(404);res.end();return;}
  try {
    res.writeHead(200, {'Content-Type': asset[1]+'; charset=utf-8','Content-Security-Policy':policy,'Cache-Control':'no-store','X-Content-Type-Options':'nosniff'});
    res.end(await readFile(web+asset[0]));
  } catch {res.writeHead(500);res.end();}
}).listen(8787, '127.0.0.1');
