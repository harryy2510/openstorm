"""Schedule checked #166 operation rows in nanoseconds. Off has no rows to schedule."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scroll-archive"))
from sources import require


def _end(rows, quantum, origin=None):
    """Place outer ends and CPU samples as early as possible in this direction."""
    reverse = origin is None
    wall = next_gap = 0
    end = origin
    offsets = None

    def earliest(user, system, floor):
        # For each counter C, every prior sample at t requires at least
        # C(now) + max(t - C(then)) - allowance. One counter can overstate
        # by < q, their sum by < 2q, even across many rows.
        if offsets is None:
            return floor
        u, s, both = offsets
        return max(floor, user + u - quantum + 1, system + s - quantum + 1,
                   user + system + both - 2 * quantum + 1)

    for row in reversed(rows) if reverse else rows:
        elapsed, u0, s0, _, u1, s1, _, outer, gap = row[6:]
        if reverse:
            u0, s0, u1, s1 = -u1, -s1, -u0, -s0
            gap, next_gap = next_gap, gap
        start = wall + gap
        wall = start + elapsed

        # The CPU samples enclose the inner wall interval. Their separation
        # also has to fit in the fixed outer duration.
        du, ds = u1 - u0, s1 - s0
        cost = max(0, du - quantum + 1, ds - quantum + 1, du + ds - 2 * quantum + 1)
        require(cost <= outer, "operation CPU exceeds outer duration")
        begin = wall - outer if end is None else max(wall - outer, end)
        first = earliest(u0, s0, begin)
        require(first <= start, "impossible CPU start")
        last = earliest(u1, s1, max(wall, first + cost))
        end = max(begin + outer, last)
        require(end - outer <= start, "impossible outer start")

        # A forced late stop can shift the entire call. Since cost <= outer,
        # moving first up to the new outer start still fits before last.
        # Publish the SAME two times to every bound, even if a different
        # component forced the delay. Never reset at a file boundary.
        first = max(first, end - outer)
        u = max(first - u0, last - u1)
        s = max(first - s0, last - s1)
        both = max(first - u0 - s0, last - u1 - s1)
        if offsets is None:
            offsets = u, s, both
        else:
            offsets = max(offsets[0], u), max(offsets[1], s), max(offsets[2], both)
    return wall, end


def check_schedule(rows, deadline_ns, quantum=1000):
    """Return the minimum span, or reject if it exceeds the inclusive deadline."""
    require(rows and quantum > 0, "missing visit clocks")
    # Reverse time gives the latest possible origin. Moving that origin
    # earlier could only advance the finish by the same amount
    # or less, since all placements are maxima of fixed and shifted bounds.
    inner_span, backwards = _end(rows, quantum)
    origin = inner_span - backwards
    _, finish = _end(rows, quantum, origin)
    span = finish - origin
    require(span <= deadline_ns, "outer span outside first hit")
    return span
