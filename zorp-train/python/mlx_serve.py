"""Serve a checkpoint pretrained here as an OpenAI-compatible endpoint.

The answer is what the checkpoint writes: its weights and the tokenizer saved
beside them, sampled token by token. A pretrained model continues text rather
than following instructions, so the prompt is the person's last message.

The model loads on the first request, after the port is bound, so a start
never waits on a large checkpoint and a checkpoint that cannot load says why
in the answer instead of in a log nobody reads.
"""

import argparse
import json
import os
import socketserver
import sys
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

MAX_NEW_TOKENS = 512


class Loaded:
    """The checkpoint's model and tokenizer, loaded once."""

    def __init__(self, checkpoint_dir):
        # mlx_train.py is written beside this script; it holds the model class
        # the checkpoint was trained with.
        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
        import mlx.core as mx
        import mlx_train

        tok_path = os.path.join(checkpoint_dir, "tokenizer.json")
        if not os.path.exists(tok_path):
            raise RuntimeError(
                "this checkpoint has no tokenizer saved with it (it was trained on synthetic "
                "tokens, or before checkpoints kept their tokenizer), so it cannot write text"
            )
        with open(os.path.join(checkpoint_dir, "config.json")) as f:
            self.config = json.load(f)
        self.mx = mx
        self.model = mlx_train.QwenModel(self.config)
        self.model.load_weights(os.path.join(checkpoint_dir, "model.safetensors"))
        self.model.eval()
        mx.eval(self.model.parameters())
        self.tokenizer = mlx_train.Tokenizer.from_file(tok_path)
        self.eos = mlx_train.eos_id(self.tokenizer)
        self.window = int(self.config.get("max_position_embeddings", 512))
        self.vocab = int(self.config["vocab_size"])

    def generate(self, prompt, max_new_tokens, temperature):
        mx = self.mx
        ids = [t for t in self.tokenizer.encode(prompt).ids if t < self.vocab]
        if not ids and self.eos is not None:
            ids = [self.eos]
        if not ids:
            return "", 0, "stop"
        start = len(ids)
        finish = "length"
        # ponytail: recomputes the whole window per token (no KV cache); fine
        # for the small models trained here, add a cache if replies get slow.
        for _ in range(max_new_tokens):
            logits = self.model(mx.array([ids[-self.window:]]))[0, -1, :]
            if temperature <= 0:
                nxt = int(mx.argmax(logits).item())
            else:
                nxt = int(mx.random.categorical(logits / temperature).item())
            if nxt == self.eos:
                finish = "stop"
                break
            ids.append(nxt)
        return self.tokenizer.decode(ids[start:]), start, finish


def prompt_from(req):
    """The text to continue: a completion's prompt, or the last user message."""
    if req.get("prompt"):
        p = req["prompt"]
        return p if isinstance(p, str) else " ".join(map(str, p))
    for msg in reversed(req.get("messages") or []):
        if isinstance(msg, dict) and msg.get("role") == "user":
            content = msg.get("content", "")
            if isinstance(content, list):
                content = " ".join(part.get("text", "") for part in content if isinstance(part, dict))
            return str(content)
    return ""


class Handler(BaseHTTPRequestHandler):
    checkpoint_dir = ""
    name = "zorp-local-model"
    loaded = None
    load_error = None

    def send_json(self, status, body):
        data = json.dumps(body).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def model(self):
        cls = type(self)
        if cls.loaded is None and cls.load_error is None:
            try:
                cls.loaded = Loaded(cls.checkpoint_dir)
            except Exception as e:  # said in every answer, not retried
                cls.load_error = str(e)
        if cls.load_error:
            raise RuntimeError(cls.load_error)
        return cls.loaded

    def do_POST(self):
        path = self.path.split("?")[0].rstrip("/")
        if path not in ("/v1/chat/completions", "/v1/completions"):
            self.send_json(404, {"error": {"message": f"no route {path}"}})
            return
        try:
            req = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        except Exception:
            self.send_json(400, {"error": {"message": "the request body is not JSON"}})
            return
        try:
            loaded = self.model()
            max_new = min(int(req.get("max_tokens") or 200), MAX_NEW_TOKENS)
            temperature = req.get("temperature")
            temperature = 0.8 if temperature is None else float(temperature)
            text, prompt_tokens, finish = loaded.generate(prompt_from(req), max_new, temperature)
        except Exception as e:
            self.send_json(500, {"error": {"message": str(e), "type": "model_error"}})
            return
        chat = "chat" in path
        choice = {"index": 0, "finish_reason": finish}
        if chat:
            choice["message"] = {"role": "assistant", "content": text}
        else:
            choice["text"] = text
        completion_tokens = len(loaded.tokenizer.encode(text).ids) if text else 0
        self.send_json(200, {
            "id": f"cmpl-zorp-{int(time.time() * 1000)}",
            "object": "chat.completion" if chat else "text_completion",
            "created": int(time.time()),
            "model": self.name,
            "choices": [choice],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": completion_tokens,
                "total_tokens": prompt_tokens + completion_tokens,
            },
        })

    def do_GET(self):
        path = self.path.split("?")[0].rstrip("/")
        if path in ("/health", "/v1/models"):
            self.send_json(200, {"object": "list", "data": [
                {"id": self.name, "object": "model", "created": int(time.time()), "owned_by": "zorp"}]})
        else:
            self.send_json(404, {"error": {"message": f"no route {path}"}})

    def log_message(self, format, *args):
        # stderr, so stdout carries only the SERVER_BOUND line.
        sys.stderr.write(f"[mlx_serve] {format % args}\n")
        sys.stderr.flush()


class LoopbackHTTPServer(HTTPServer):
    """Bind without the reverse DNS lookup HTTPServer.server_bind does.

    The base class asks socket.getfqdn for the address it just bound, which
    is a reverse lookup that can sit for tens of seconds on a machine with
    no reverse resolution for 127.0.0.1. Nothing here reads server_name, and
    the caller is waiting on the SERVER_BOUND line that comes after the bind.
    """

    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name = "127.0.0.1"
        self.server_port = self.server_address[1]


def exit_with_parent():
    """Exit when Zorp does. Zorp quitting never runs its kill-on-drop, so a
    server left behind would hold the model in memory until reboot."""
    import threading

    parent = os.getppid()

    def watch():
        while os.getppid() == parent:
            time.sleep(2)
        os._exit(0)

    threading.Thread(target=watch, daemon=True).start()


def run_server(port: int, checkpoint_dir: str, name: str):
    if not os.path.exists(checkpoint_dir):
        sys.stderr.write(f"Checkpoint directory does not exist: {checkpoint_dir}\n")
        sys.exit(1)
    exit_with_parent()
    Handler.checkpoint_dir = checkpoint_dir
    Handler.name = name
    server = LoopbackHTTPServer(("127.0.0.1", port), Handler)
    sys.stdout.write(f"SERVER_BOUND:{server.server_address[1]}\n")
    sys.stdout.flush()
    server.serve_forever()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Zorp Local MLX Inference Server")
    parser.add_argument("--port", type=int, default=0, help="Port to bind (0 for ephemeral)")
    parser.add_argument("--checkpoint", type=str, required=True, help="Checkpoint directory")
    parser.add_argument("--name", type=str, default="zorp-local-model", help="model name chat requests use")
    args = parser.parse_args()
    run_server(args.port, args.checkpoint, args.name)
