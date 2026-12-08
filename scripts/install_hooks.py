#!/usr/bin/env python3
"""Preview/install global hooks, preserving unrelated hooks and making backups.

The explicit --install option registers trust only for these exact definitions,
using hashes returned by the installed Codex version (never bypassing trust).
--claude targets Claude Code's settings.json instead; --gemini targets
Antigravity's ~/.gemini/config/hooks.json. Neither has a trust registry.
"""
import argparse
from datetime import datetime
import json
import os
from pathlib import Path
import shlex
import shutil
import sys

from codex_rpc import CodexRPC

ROOT = Path(__file__).resolve().parents[1]
CODEX_DIR = Path(os.environ.get("CODEX_HOME", Path.home() / ".codex"))
HOOKS_PATH = CODEX_DIR / "hooks.json"
CONFIG_PATH = CODEX_DIR / "config.toml"
GUIDANCE_PATH = CODEX_DIR / "AGENTS.md"
GUIDANCE_SOURCE = ROOT / "docs/codex/AGENTS.md"
GUIDANCE_START = "<!-- desktop-notify:begin -->"
GUIDANCE_END = "<!-- desktop-notify:end -->"
HOOK_SCRIPT = str(ROOT / "scripts/codex_hook.py")
# Each install self-reports its agent; the hook's environment detection is a fallback.
COMMAND = shlex.join([sys.executable, HOOK_SCRIPT, "--agent", "codex"])
CLAUDE_COMMAND = shlex.join([sys.executable, HOOK_SCRIPT, "--agent", "claude_code"])
GEMINI_COMMAND = shlex.join([sys.executable, HOOK_SCRIPT, "--agent", "gemini"])
OLD_COMMAND = "for i in 1 2 3; do afplay /Users/bt/dev/storyteller/artcraft/frontend/apps/artcraft/app/public/resources/sound/smrpg_flower.wav ; sleep 0.5; done &"
MATCHER = r"(^|.*[._])(request_user_input(_async)?|AskUserQuestion)$"
GEMINI_MATCHER = r"(^|.*[._])(ask_question|request_user_input(_async)?|AskUserQuestion)$"
GEMINI_HOOK_NAME = "desktop-notify"
GEMINI_HOOKS = Path(os.environ.get("GEMINI_CONFIG_DIR", Path.home() / ".gemini/config")) / "hooks.json"
STATUS = "Notifying through Desktop Notify"
# (event, matcher, timeout seconds, status message). Alerts may cold-build and
# start the service, hence 720 s. Working updates never start it, so they get
# short limits and no status line (PostToolUse runs after every tool). All are
# synchronous: an asynchronous PostToolUse could land after a newer question.
EVENTS = [
    ("Stop", None, 720, STATUS),
    ("PermissionRequest", None, 720, STATUS),
    ("PreToolUse", MATCHER, 720, STATUS),
    ("UserPromptSubmit", None, 30, None),
    ("PostToolUse", None, 10, None),
]
# Claude Code also reports turns that end on an API error.
CLAUDE_EVENTS = EVENTS + [("StopFailure", None, 720, STATUS)]
CLAUDE_SETTINGS = Path(os.environ.get("CLAUDE_CONFIG_DIR", Path.home() / ".claude")) / "settings.json"
# Earlier Claude Code wiring called legacy sound-only endpoints: /loop_* and /stop
# clear every session's row, so they must not run alongside the row-based hook.
LEGACY_CLAUDE_SCRIPTS = ("agent_notify.sh", "agent_notify_on_notification.sh")


def ours(command):
    """Any earlier or current invocation of this repository's hook script."""
    return command == OLD_COMMAND or HOOK_SCRIPT in (command or "")


def hook_group(matcher, timeout, status, command=COMMAND):
    handler = {"type": "command", "command": command, "timeout": timeout}
    if status:
        handler["statusMessage"] = status
    return {"hooks": [handler], **({"matcher": matcher} if matcher else {})}


def configuration():
    document = json.loads(HOOKS_PATH.read_text()) if HOOKS_PATH.exists() else {"hooks": {}}
    hooks = document.setdefault("hooks", {})
    for name, matcher, timeout, status in EVENTS:
        groups = []
        for group in hooks.get(name, []):
            handlers = [h for h in group.get("hooks", []) if not ours(h.get("command"))]
            if handlers:
                groups.append({**group, "hooks": handlers})
        groups.append(hook_group(matcher, timeout, status))
        hooks[name] = groups
    return document


def claude_configuration():
    """Same events, command, and matcher as Codex, in Claude Code's settings.json."""
    document = json.loads(CLAUDE_SETTINGS.read_text()) if CLAUDE_SETTINGS.exists() else {}
    hooks = document.setdefault("hooks", {})
    for name in list(hooks):
        groups = []
        for group in hooks[name]:
            handlers = [h for h in group.get("hooks", [])
                        # Any interpreter or arguments running this repo's hook count as ours.
                        if not ours(h.get("command"))
                        and not any(script in h.get("command", "") for script in LEGACY_CLAUDE_SCRIPTS)]
            if handlers:
                groups.append({**group, "hooks": handlers})
        if groups:
            hooks[name] = groups
        else:
            del hooks[name]
    for name, matcher, timeout, status in CLAUDE_EVENTS:
        hooks.setdefault(name, []).append(hook_group(matcher, timeout, status, CLAUDE_COMMAND))
    return document


def install_claude():
    document = claude_configuration()
    if CLAUDE_SETTINGS.exists():
        backup = CLAUDE_SETTINGS.with_name(CLAUDE_SETTINGS.name + ".desktop-notify-backup-"
                                           + datetime.now().strftime("%Y%m%d-%H%M%S-%f"))
        shutil.copy2(CLAUDE_SETTINGS, backup)
        print(f"Backup: {backup}")
    CLAUDE_SETTINGS.parent.mkdir(parents=True, exist_ok=True)
    temporary = CLAUDE_SETTINGS.with_suffix(".json.desktop-notify-tmp")
    temporary.write_text(json.dumps(document, indent=2) + "\n")
    temporary.replace(CLAUDE_SETTINGS)
    print(f"Claude Code hooks: {CLAUDE_SETTINGS}")


def gemini_configuration():
    """Antigravity global hooks.json: top-level named hooks, grouped tool events, flat lifecycle events."""
    document = json.loads(GEMINI_HOOKS.read_text()) if GEMINI_HOOKS.exists() else {}
    handler = lambda timeout: {"type": "command", "command": GEMINI_COMMAND, "timeout": timeout}
    document[GEMINI_HOOK_NAME] = {
        "PreToolUse": [{"matcher": GEMINI_MATCHER, "hooks": [handler(720)]}],
        "PostToolUse": [{"matcher": "*", "hooks": [handler(10)]}],
        "PreInvocation": [handler(30)],
        "Stop": [handler(720)],
    }
    return document


def install_gemini():
    document = gemini_configuration()
    if GEMINI_HOOKS.exists():
        backup = GEMINI_HOOKS.with_name(GEMINI_HOOKS.name + ".desktop-notify-backup-"
                                        + datetime.now().strftime("%Y%m%d-%H%M%S-%f"))
        shutil.copy2(GEMINI_HOOKS, backup)
        print(f"Backup: {backup}")
    GEMINI_HOOKS.parent.mkdir(parents=True, exist_ok=True)
    temporary = GEMINI_HOOKS.with_suffix(".json.desktop-notify-tmp")
    temporary.write_text(json.dumps(document, indent=2) + "\n")
    temporary.replace(GEMINI_HOOKS)
    print(f"Gemini/Antigravity hooks: {GEMINI_HOOKS}")


def own_hooks(rpc):
    result = rpc.call("hooks/list", {"cwds": [str(ROOT)]})
    hooks = []
    for entry in result["data"]:
        if entry.get("errors"):
            raise RuntimeError(entry["errors"])
        hooks.extend(h for h in entry["hooks"]
                     if h["sourcePath"] == str(HOOKS_PATH) and h.get("command") == COMMAND)
    if len(hooks) != len(EVENTS):
        raise RuntimeError(f"Expected {len(EVENTS)} Desktop Notify hooks, got {len(hooks)}")
    return hooks


def guidance_block():
    source = GUIDANCE_SOURCE.read_text().replace("@DESKTOP_NOTIFY_ROOT@", str(ROOT)).rstrip()
    return f"{GUIDANCE_START}\n{source}\n{GUIDANCE_END}\n"


def guidance_configuration():
    """Replace only our marked section; leave personal instructions intact."""
    original = GUIDANCE_PATH.read_text() if GUIDANCE_PATH.exists() else ""
    starts, ends = original.count(GUIDANCE_START), original.count(GUIDANCE_END)
    if starts == ends == 0:
        return original + ("\n\n" if original and not original.endswith("\n\n") else "") + guidance_block()
    if starts != 1 or ends != 1 or original.index(GUIDANCE_END) < original.index(GUIDANCE_START):
        raise RuntimeError(f"Unbalanced Desktop Notify markers in {GUIDANCE_PATH}; leaving guidance unchanged")
    before, rest = original.split(GUIDANCE_START, 1)
    _, after = rest.split(GUIDANCE_END, 1)
    return before + guidance_block().rstrip("\n") + after


def guidance_link():
    link = GUIDANCE_PATH.with_name("CLAUDE.md")
    if (link.exists() or link.is_symlink()) and not (link.is_symlink() and os.readlink(link) == "AGENTS.md"):
        raise RuntimeError(f"{link} already exists and is not CLAUDE.md -> AGENTS.md; leaving it unchanged")
    return link


def install(with_guidance=False):
    document = configuration()
    guidance = guidance_configuration() if with_guidance else None
    link = guidance_link() if with_guidance else None
    CODEX_DIR.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now().strftime("%Y%m%d-%H%M%S-%f")
    for path in (HOOKS_PATH, CONFIG_PATH, *([GUIDANCE_PATH] if with_guidance else [])):
        if path.exists():
            backup = path.with_name(path.name + ".desktop-notify-backup-" + stamp)
            shutil.copy2(path, backup)
            print(f"Backup: {backup}")
    temporary = HOOKS_PATH.with_suffix(".json.desktop-notify-tmp")
    temporary.write_text(json.dumps(document, indent=2) + "\n")
    temporary.replace(HOOKS_PATH)
    with CodexRPC() as rpc:
        hooks = own_hooks(rpc)
        edits = [{"keyPath": f'hooks.state.{json.dumps(h["key"])}.trusted_hash',
                  "value": h["currentHash"], "mergeStrategy": "replace"} for h in hooks]
        edits += [{"keyPath": f'hooks.state.{json.dumps(h["key"])}.enabled',
                   "value": True, "mergeStrategy": "replace"} for h in hooks]
        edits.append({"keyPath": "features.hooks", "value": True, "mergeStrategy": "replace"})
        rpc.call("config/batchWrite", {"edits": edits, "filePath": str(CONFIG_PATH)})
    if with_guidance:
        temporary = GUIDANCE_PATH.with_suffix(".md.desktop-notify-tmp")
        temporary.write_text(guidance)
        temporary.replace(GUIDANCE_PATH)
        if not link.is_symlink():
            link.symlink_to("AGENTS.md")
    verify(with_guidance)


def verify(with_guidance=False):
    with CodexRPC() as rpc:
        for hook in own_hooks(rpc):
            print(f'{hook["eventName"]}: enabled={hook["enabled"]}, trust={hook["trustStatus"]}, command={hook["command"]}')
            if not hook["enabled"] or hook["trustStatus"] != "trusted":
                raise RuntimeError("Hook is not enabled and trusted")
    print(f"Global hooks: {HOOKS_PATH}")
    print(f"Hook trust: {CONFIG_PATH}")
    if with_guidance:
        if not GUIDANCE_PATH.exists() or GUIDANCE_PATH.read_text() != guidance_configuration():
            raise RuntimeError("Desktop Notify guidance is absent or outdated; reinstall with --with-guidance")
        if not guidance_link().is_symlink():
            raise RuntimeError("Missing CLAUDE.md -> AGENTS.md guidance link")
        print(f"Codex guidance: {GUIDANCE_PATH}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--install", action="store_true")
    mode.add_argument("--verify", action="store_true")
    target = parser.add_mutually_exclusive_group()
    target.add_argument("--claude", action="store_true", help="target Claude Code instead of Codex")
    target.add_argument("--gemini", action="store_true", help="target Antigravity/Gemini (~/.gemini/config/hooks.json)")
    parser.add_argument("--with-guidance", action="store_true", help="also manage Desktop Notify instructions in Codex AGENTS.md")
    args = parser.parse_args()
    if (args.claude or args.gemini) and args.with_guidance:
        parser.error("--with-guidance applies to Codex only")
    if args.claude:
        if args.verify:
            parser.error("--verify applies to Codex hook trust only")
        install_claude() if args.install else print(json.dumps(claude_configuration(), indent=2))
    elif args.gemini:
        if args.verify:
            parser.error("--verify applies to Codex hook trust only")
        install_gemini() if args.install else print(json.dumps(gemini_configuration(), indent=2))
    elif args.install:
        install(args.with_guidance)
    elif args.verify:
        verify(args.with_guidance)
    else:
        print(json.dumps(configuration(), indent=2))
        if args.with_guidance:
            guidance_link()
            print(f"\nGuidance: {GUIDANCE_PATH}\n{guidance_configuration()}")
