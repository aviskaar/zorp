"""Serve a fine-tuned adapter on loopback through mlx-lm's own server.

Prints `SERVER_BOUND:<port>` on stdout, which is what the registry waits for.
The model loads on the first request, in mlx-lm's generation thread: MLX
streams are per thread, and a model loaded here would not run there. Requests naming `--name` as the
model get the base model with the adapter; mlx-lm otherwise only knows the
name `default_model`, which would be all the chat model picker could show.
"""

import argparse
import socket
import sys

from mlx_lm import server


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", required=True, help="base model the adapter was trained on")
    parser.add_argument("--adapter-path", required=True)
    parser.add_argument("--name", required=True, help="model name chat requests use")
    args = parser.parse_args()

    original_run = server.run

    def run(host, port, provider, **kwargs):
        # ponytail: reaches into ModelProvider's maps, pinned to the mlx-lm
        # build in environment.rs; a CLI flag for model aliases replaces it.
        provider._model_map[args.name] = provider.cli_args.model
        provider._adapter_map[args.name] = provider.cli_args.adapter_path
        probe = socket.socket()
        probe.bind(("127.0.0.1", 0))
        bound = probe.getsockname()[1]
        probe.close()
        sys.stdout.write("SERVER_BOUND:%d\n" % bound)
        sys.stdout.flush()
        original_run("127.0.0.1", bound, provider, **kwargs)

    server.run = run
    sys.argv = [
        sys.argv[0], "--model", args.model, "--adapter-path", args.adapter_path,
        # mlx_finetune.py renders every row with thinking off; a prompt
        # rendered differently here is one the adapter never saw.
        "--chat-template-args", '{"enable_thinking": false}',
    ]
    server.main()


if __name__ == "__main__":
    main()
