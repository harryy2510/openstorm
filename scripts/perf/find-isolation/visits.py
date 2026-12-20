"""Decode one isolated Find launch for T149 after checking its full schedule."""
from visit_binding import OPERATIONS, bind
from visit_schedule import check_schedule


def decode(path, ticket, mode, logs):
    """Match T146's parsed records. Keep the same traversal even with probes off."""
    bound = bind(path, ticket, mode, logs)
    rows = bound["rows"]
    visits = []
    if mode == "on":
        check_schedule(rows, bound["deadline_ns"], bound["quantum_ns"])
        for start in range(0, len(rows), 4):
            visit = {}
            for op, row in zip(OPERATIONS, rows[start:start+4]):
                elapsed, u0, s0, _, u1, s1 = row[6:12]
                visit[op + "_elapsed_ns"] = elapsed
                visit[op + "_user_ns"] = u1 - u0
                visit[op + "_system_ns"] = s1 - s0
            visits.append(visit)
    return dict(pid=bound["pid"], ids=bound["ids"],
                callback_return_ns=bound["callback_return_ns"], visits=visits)
