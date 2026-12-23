"""Resolve ASLR-adjusted macOS executable offsets without attaching to a process."""
import json
import subprocess
import sys

sys.path.insert(0, subprocess.check_output(["lldb", "-P"], text=True).strip())
import lldb


def resolve(target, offset):
    base = target.GetModuleAtIndex(0).GetObjectFileHeaderAddress().GetFileAddress()
    address = target.ResolveFileAddress(base + offset)
    entry = address.GetLineEntry()
    file, line = entry.GetFileSpec(), entry.GetLine()
    block = address.GetBlock().GetContainingInlinedBlock()
    frames = []
    while block.IsValid():
        frames.append([block.GetInlinedName(), str(file), line])
        file, line = block.GetInlinedCallSiteFile(), block.GetInlinedCallSiteLine()
        block = block.GetParent().GetContainingInlinedBlock()
    name = address.GetFunction().GetName() or address.GetSymbol().GetName()
    frames.append([name or "?", str(file), line])
    return frames


if __name__ == "__main__":
    debugger = lldb.SBDebugger.Create()
    try:
        target = debugger.CreateTarget(sys.argv[1])
        if not target.IsValid():
            raise RuntimeError("cannot load profiling binary")
        json.dump([resolve(target, off) for off in json.load(sys.stdin)], sys.stdout)
    finally:
        lldb.SBDebugger.Destroy(debugger)
