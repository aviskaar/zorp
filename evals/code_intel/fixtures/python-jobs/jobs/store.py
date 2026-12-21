from .util import trace


def save(job):
    trace(job)
    _write(job)


def _write(job):
    return job


def load():
    return _read()


def _read():
    return None
