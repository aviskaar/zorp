from jobs.queue import Queue, drain


def run():
    q = Queue()
    q.push("a")
    drain(q)
