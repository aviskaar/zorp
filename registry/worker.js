// Serves the R2 bucket as the static model registry (spec/registry/v1). The request path is the
// object key. There is no per-model code here: publishing a new model only uploads files.
// Cache-Control is stored on each object at upload (see publish.sh); objects without one get no-cache.
export default {
  async fetch(req, env) {
    if (req.method !== "GET" && req.method !== "HEAD") {
      return new Response("method not allowed\n", { status: 405, headers: { allow: "GET, HEAD" } });
    }
    const key = new URL(req.url).pathname.slice(1);
    const obj = key && (req.method === "HEAD" ? await env.BUCKET.head(key) : await env.BUCKET.get(key));
    if (!obj) return new Response("not found\n", { status: 404, headers: { "cache-control": "no-store" } });
    const h = new Headers();
    obj.writeHttpMetadata(h);
    h.set("etag", obj.httpEtag);
    h.set("content-length", String(obj.size));
    if (!h.has("cache-control")) h.set("cache-control", "no-cache");
    return new Response(req.method === "HEAD" ? null : obj.body, { headers: h });
  },
};
