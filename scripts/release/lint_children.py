"""Track the images observed between packaged Problems acknowledgements."""

from pathlib import Path

APP = Path("Contents/MacOS/openstorm")
HELPER = Path("Contents/Resources/tsgolint/tsgolint")
SERVER = Path("Contents/Resources/typescript/lib/tsc")


class LintChildren:
    def __init__(self, app, missing):
        self.app = app
        self.missing = missing
        self.seen = set()
        self.live = {}
        self.helpers = set()

    def sample(self, phase, paths):
        for pid in self.live.keys() - paths.keys():
            if self.live.pop(pid) is None:
                raise RuntimeError(f"{phase}: unresolved child {pid} disappeared")
        for pid, path in paths.items():
            if pid not in self.live:
                if pid in self.seen:
                    raise RuntimeError(f"{phase}: reused child PID {pid}")
                self.seen.add(pid)
                self.live[pid] = None
            previous = self.live[pid]
            if path is None or path == previous:
                continue
            if previous is not None:
                raise RuntimeError(f"{phase}: child {pid} changed from {previous} to {path}")
            # Darwin can expose the parent's image before spawn installs the
            # new executable. Keep looking up this PID until it resolves.
            if path == self.app / APP:
                continue
            if path == self.app / HELPER and not self.missing and phase != "closed":
                self.helpers.add(pid)
            elif path != self.app / SERVER:
                raise RuntimeError(f"{phase}: unexpected child {pid} {path}")
            self.live[pid] = path
            print(f"{phase}: child {pid} {path}", flush=True)

    def checkpoint(self, phase, alive):
        for pid, path in self.live.items():
            if path is None:
                raise RuntimeError(f"{phase}: unresolved child {pid} at checkpoint")
        if len(self.helpers) != int(not self.missing and phase != "closed"):
            raise RuntimeError(f"{phase}: wrong bundled launches: {self.helpers}")
        for pid in self.helpers:
            if alive(pid):
                raise RuntimeError(f"{phase}: lint child {pid} survived publication")
            self.live.pop(pid, None)
        self.helpers.clear()
