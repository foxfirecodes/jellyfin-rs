"""Select coding help without giving agents control over job outcomes."""

import json
from pathlib import Path
import subprocess


def inventory(args):
    try:
        result = subprocess.run(["paseo", *args, "--json"], capture_output=True, text=True,
                                check=True, timeout=5)
        rows = json.loads(result.stdout)
        return rows if isinstance(rows, list) else []
    except (OSError, ValueError, subprocess.SubprocessError):
        return []


def choices():
    return inventory(["ls", "--global"]), inventory(["workspace", "ls"])


def same_repository(path, git_common):
    if not isinstance(path, str) or not path:
        return False
    try:
        result = subprocess.run(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
                                cwd=path, capture_output=True, text=True, check=True, timeout=4)
        return result.stdout.strip() == str(git_common)
    except (OSError, subprocess.SubprocessError):
        return False


def request_help(job, config, repo, git_common):
    targets = [value for value in (job["agent"], config[f"agent_{job['kind']}"], config["agent"]) if value]
    workspace_id = config[f"workspace_{job['kind']}"] or config["workspace"]
    if not targets and not workspace_id:
        return
    agents, workspaces = choices()
    isolated = {item["cwd"] for item in workspaces
                if isinstance(item.get("cwd"), str) and item.get("isolation") == "worktree"
                and Path(item["cwd"]).resolve() != repo}
    prompt = (f"Workflow job #{job['id']} ({job['kind']}) failed for commit {job['revision']}. "
              f"Failed step: {job['step']}. Inspect the private tracker's Workflow job detail "
              f"before choosing a fix. Work on an isolated branch. Submit a new commit when ready; "
              f"the runner owns merges and releases.")
    eligible = next((agent for target in targets for agent in agents
                     if agent.get("id") == target and agent.get("status") == "idle"
                     and agent.get("cwd") in isolated
                     and same_repository(agent.get("cwd"), git_common)), None)
    if eligible:
        command = ["send", "--no-wait", "--behavior", "steer", eligible["id"], prompt]
    else:
        workspace = next((item for item in workspaces
                          if item.get("workspaceId") == workspace_id
                          and item.get("cwd") in isolated
                          and same_repository(item.get("cwd"), git_common)), None)
        if not workspace or any(agent.get("cwd") == workspace["cwd"] and agent.get("status") != "idle"
                                for agent in agents):
            return
        clean = subprocess.run(["git", "status", "--porcelain"], cwd=workspace["cwd"], timeout=4,
                               capture_output=True, text=True, check=True)
        if clean.stdout.strip():
            return
        command = ["run", "--no-wait", "--workspace", workspace["workspaceId"],
                   "--provider", config["provider"], "--title", f"Workflow job {job['id']}"]
        for field in ("thinking", "mode"):
            if config[field]:
                command.extend((f"--{field}", config[field]))
        command.append(prompt)
    subprocess.run(["paseo", *command], cwd=repo, timeout=15, check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
