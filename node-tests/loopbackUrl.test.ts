import assert from "node:assert/strict";
import test from "node:test";
import { loopbackPort, onServerHost, withOrigin } from "../src/lib/loopbackUrl.ts";

test("loopbackPort spots loopback http(s) links only", () => {
  assert.equal(loopbackPort("http://localhost:5199/problems/x"), 5199);
  assert.equal(loopbackPort("http://127.0.0.1:3000"), 3000);
  assert.equal(loopbackPort("http://127.1.2.3:8080/"), 8080);
  assert.equal(loopbackPort("http://[::1]:4000/"), 4000);
  assert.equal(loopbackPort("http://0.0.0.0:5173"), 5173);
  assert.equal(loopbackPort("http://app.localhost:5173"), 5173);
  assert.equal(loopbackPort("http://localhost/"), 80);
  assert.equal(loopbackPort("https://localhost/"), 443);
  assert.equal(loopbackPort("https://example.com:5199/"), null);
  assert.equal(loopbackPort("http://deck.tail1.ts.net:5199/"), null);
  assert.equal(loopbackPort("file:///etc/hosts"), null);
  assert.equal(loopbackPort("not a url"), null);
});

test("withOrigin keeps path, query and fragment", () => {
  assert.equal(
    withOrigin("http://localhost:5199/problems/static-range-sum?tab=1#top", "https://deck.tail1.ts.net:5199"),
    "https://deck.tail1.ts.net:5199/problems/static-range-sum?tab=1#top",
  );
  assert.equal(withOrigin("http://localhost:3000", "https://deck.tail1.ts.net:8444"), "https://deck.tail1.ts.net:8444/");
});

test("onServerHost swaps in the server host, never another loopback", () => {
  assert.equal(
    onServerHost("http://localhost:5199/a?b=1", "https://deck.tail1.ts.net:8443"),
    "http://deck.tail1.ts.net:5199/a?b=1",
  );
  assert.equal(onServerHost("http://localhost:5199/", "http://100.64.0.2:7421"), "http://100.64.0.2:5199/");
  assert.equal(onServerHost("http://localhost:5199/", "http://127.0.0.1:7421"), null);
  assert.equal(onServerHost("https://example.com/", "https://deck.tail1.ts.net:8443"), null);
});
