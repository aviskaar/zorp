from .store import save, load as fetch
from . import util


class Queue:
    def __init__(self):
        self.items = []

    def push(self, job):
        self.items.append(job)
        save(job)
        self._log("push")

    def pop(self):
        job = fetch()
        util.trace(job)
        return job

    def _log(self, what):
        util.trace(what)


def drain(q):
    while True:
        job = q.pop()
        if job is None:
            return
