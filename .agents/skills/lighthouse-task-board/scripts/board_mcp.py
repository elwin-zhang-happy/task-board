#!/usr/bin/env python3
"""Lighthouse Task Board MCP server (stdio, Python 3 standard library only).

A thin adapter over ``scripts/tb``: every tool call forwards to the same guarded
client agents use from the CLI, so the card template, status flow and archive
guard stay in one place. The server itself adds no business logic.

The MCP host launches this process outside its command sandbox, so the loopback
HTTP calls to the local board are not blocked by sandbox network rules.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path
from typing import Any, cast

SERVER_NAME = "lighthouse-task-board"
SERVER_VERSION = "1.0.0"
PROTOCOL_VERSIONS = ("2025-06-18", "2025-03-26", "2024-11-05")
TB = Path(__file__).resolve().with_name("tb")
# tb enforces its own 60s watchdog; this is only a backstop.
TB_TIMEOUT = 120

PRIORITIES = ["urgent", "high", "medium", "low", "none"]

INSTRUCTIONS = (
    "取卡直接调用 show：card 接受编号、#编号、UUID 或标题片段，comments=true 时"
    "连同评论返回。写卡前先 show；状态只能通过 move 修改；建卡描述必须包含背景、"
    "目标、实现步骤、基线和验收标准。每张卡属于一个项目，add 可用 project 指定"
    "项目名或 ID，省略时归入默认项目。不要归档或删除卡片。"
)

TOOLS: list[dict[str, Any]] = [
    {
        "name": "show",
        "description": (
            "读取一张卡片的完整内容：标题、状态、优先级、描述、验收标准和评论。"
            "取卡只用这一个调用，不要先 ls 或 find。card 接受编号（12 或 #12）、"
            "UUID 或标题片段。"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "card": {
                    "type": "string",
                    "description": "卡片引用：编号（12 或 #12）、UUID，或标题片段",
                },
                "comments": {
                    "type": "boolean",
                    "description": "同时返回评论，默认 true",
                    "default": True,
                },
            },
            "required": ["card"],
        },
        "annotations": {"readOnlyHint": True},
    },
    {
        "name": "ls",
        "description": "按看板顺序列出卡片（编号、状态、优先级、标题）。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "status": {
                    "type": "string",
                    "description": "状态 key 或中文名；传 all 表示包含已归档",
                },
                "project": {
                    "type": "string",
                    "description": "只列某个项目的卡片：项目名或项目 ID",
                },
                "limit": {"type": "integer", "minimum": 1, "maximum": 2000},
                "all": {"type": "boolean", "description": "包含已归档卡片"},
            },
        },
        "annotations": {"readOnlyHint": True},
    },
    {
        "name": "find",
        "description": (
            "在标题和描述里搜索卡片；中文用默认子串搜索，英文可加 fts 用 FTS5。"
            "full=true 时返回每张卡片的完整内容。"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 100},
                "full": {"type": "boolean", "description": "返回完整内容"},
                "fts": {"type": "boolean", "description": "FTS5 全文检索"},
            },
            "required": ["query"],
        },
        "annotations": {"readOnlyHint": True},
    },
    {
        "name": "add",
        "description": (
            "创建卡片。description 必须包含五个小节（## 背景、## 目标、"
            "## 实现步骤、## 基线、## 验收标准）和至少一条 `- [ ]` 验收条目，"
            "否则会被拒绝。一个卡片只做一件可独立验收的功能。"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "title": {"type": "string", "description": "1–200 字符"},
                "description": {
                    "type": "string",
                    "description": "完整卡片描述（Markdown，≤20,000 字符）",
                },
                "status": {
                    "type": "string",
                    "description": "初始状态，默认 todo；排期前用 backlog",
                },
                "priority": {"type": "string", "enum": PRIORITIES},
                "labels": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "标签名或 UUID",
                },
                "parent": {
                    "type": "string",
                    "description": "父卡片引用（编号、UUID 或标题片段）",
                },
                "project": {
                    "type": "string",
                    "description": "项目名或项目 ID；省略时归入默认项目",
                },
                "allow_duplicate": {
                    "type": "boolean",
                    "description": "允许与现有未归档卡片同标题",
                },
                "allow_missing_acceptance": {
                    "type": "boolean",
                    "description": "跳过描述规范检查（仅用户明确要求时使用）",
                },
            },
            "required": ["title", "description"],
        },
    },
    {
        "name": "move",
        "description": (
            "把卡片移到某个状态列的列首。status 接受 backlog/todo/in_progress/"
            "in_review/done/blocked/cancelled，也接受中文（执行中、测试中、已完成、"
            "阻塞）。"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "card": {"type": "string"},
                "status": {"type": "string"},
            },
            "required": ["card", "status"],
        },
    },
    {
        "name": "comment",
        "description": "给卡片追加一条评论（不幂等，每次调用新增一条）。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "card": {"type": "string"},
                "body": {"type": "string", "description": "评论正文"},
            },
            "required": ["card", "body"],
        },
    },
    {
        "name": "edit",
        "description": (
            "修改卡片标题、描述或优先级（不能改状态）。修改描述同样要通过建卡规范"
            "检查。"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "card": {"type": "string"},
                "title": {"type": "string"},
                "description": {"type": "string"},
                "priority": {"type": "string", "enum": PRIORITIES},
                "allow_missing_acceptance": {"type": "boolean"},
            },
            "required": ["card"],
        },
    },
    {
        "name": "api",
        "description": (
            "通用 API 调用：标签、子任务、评论、活动、agent 和 run 等。path 可写 "
            "issues 或 /api/issues；body 是 JSON 对象。归档请求会被拒绝。"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "method": {"type": "string", "enum": ["GET", "POST", "PATCH", "DELETE"]},
                "path": {"type": "string", "description": "例如 issues/12/activity"},
                "body": {"type": "object", "description": "JSON 请求体"},
            },
            "required": ["method", "path"],
        },
    },
    {
        "name": "doctor",
        "description": "检查连接、token（打码）和状态列；取卡失败时先运行它。",
        "inputSchema": {"type": "object", "properties": {}},
        "annotations": {"readOnlyHint": True},
    },
]


class ToolInputError(Exception):
    """Raised when a tool argument is missing or has the wrong shape."""


def _text(args: dict[str, Any], key: str, required: bool = False) -> str | None:
    value = args.get(key)
    if value is None:
        if required:
            raise ToolInputError(f"缺少参数 {key}")
        return None
    if not isinstance(value, str):
        raise ToolInputError(f"参数 {key} 必须是字符串")
    value = value.strip()
    if required and not value:
        raise ToolInputError(f"参数 {key} 不能为空")
    return value or None


def _required_text(args: dict[str, Any], key: str) -> str:
    """Like `_text(..., required=True)`, but typed as `str` for the callers."""
    return cast(str, _text(args, key, required=True))


def _bool(args: dict[str, Any], key: str, default: bool = False) -> bool:
    value = args.get(key)
    if value is None:
        return default
    if isinstance(value, bool):
        return value
    if isinstance(value, str):
        return value.strip().lower() in ("1", "true", "yes", "on")
    return bool(value)


def _int(
    args: dict[str, Any],
    key: str,
    low: int | None = None,
    high: int | None = None,
) -> int | None:
    value = args.get(key)
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ToolInputError(f"参数 {key} 必须是整数")
    value = int(value)
    if low is not None and value < low:
        raise ToolInputError(f"参数 {key} 不能小于 {low}")
    if high is not None and value > high:
        raise ToolInputError(f"参数 {key} 不能大于 {high}")
    return value


def _priority(args: dict[str, Any]) -> str | None:
    value = _text(args, "priority")
    if value is not None and value not in PRIORITIES:
        raise ToolInputError(f"priority 必须是 {', '.join(PRIORITIES)}")
    return value


def _build_show(args: dict[str, Any]) -> tuple[list[str], str | None]:
    argv = ["show", _required_text(args, "card")]
    if _bool(args, "comments", True):
        argv.append("--comments")
    return argv, None


def _build_ls(args: dict[str, Any]) -> tuple[list[str], str | None]:
    status = _text(args, "status")
    argv = ["ls"]
    if status and status not in ("all", "*"):
        argv.append(status)
    if status in ("all", "*") or _bool(args, "all"):
        argv.append("--all")
    project = _text(args, "project")
    if project:
        argv += ["--project", project]
    limit = _int(args, "limit", low=1, high=2000)
    if limit is not None:
        argv += ["--limit", str(limit)]
    return argv, None


def _build_find(args: dict[str, Any]) -> tuple[list[str], str | None]:
    argv = ["find", _required_text(args, "query")]
    limit = _int(args, "limit", low=1, high=100)
    if limit is not None:
        argv += ["--limit", str(limit)]
    if _bool(args, "full"):
        argv.append("--full")
    if _bool(args, "fts"):
        argv.append("--fts")
    return argv, None


def _build_add(args: dict[str, Any]) -> tuple[list[str], str | None]:
    argv = [
        "add",
        "--title",
        _required_text(args, "title"),
        "--desc-file",
        "-",
    ]
    status = _text(args, "status")
    if status:
        argv += ["--status", status]
    priority = _priority(args)
    if priority:
        argv += ["--priority", priority]
    labels = args.get("labels") or []
    if not isinstance(labels, list) or not all(
        isinstance(label, str) and label.strip() for label in labels
    ):
        raise ToolInputError("labels 必须是字符串数组")
    for label in labels:
        argv += ["--label", label.strip()]
    parent = _text(args, "parent")
    if parent:
        argv += ["--parent", parent]
    project = _text(args, "project")
    if project:
        argv += ["--project", project]
    if _bool(args, "allow_duplicate"):
        argv.append("--allow-duplicate")
    if _bool(args, "allow_missing_acceptance"):
        argv.append("--allow-missing-acceptance")
    return argv, _required_text(args, "description")


def _build_move(args: dict[str, Any]) -> tuple[list[str], str | None]:
    return [
        "move",
        _required_text(args, "card"),
        _required_text(args, "status"),
    ], None


def _build_comment(args: dict[str, Any]) -> tuple[list[str], str | None]:
    return (
        ["comment", _required_text(args, "card"), "--file", "-"],
        _required_text(args, "body"),
    )


def _build_edit(args: dict[str, Any]) -> tuple[list[str], str | None]:
    argv = ["edit", _text(args, "card", required=True)]
    title = _text(args, "title")
    description = _text(args, "description")
    priority = _priority(args)
    if not title and not description and not priority:
        raise ToolInputError("edit 至少需要 title、description、priority 之一")
    if title:
        argv += ["--title", title]
    if description:
        argv += ["--desc-file", "-"]
    if priority:
        argv += ["--priority", priority]
    if _bool(args, "allow_missing_acceptance"):
        argv.append("--allow-missing-acceptance")
    return argv, description


def _build_api(args: dict[str, Any]) -> tuple[list[str], str | None]:
    method = _required_text(args, "method").upper()
    if method not in ("GET", "POST", "PATCH", "DELETE"):
        raise ToolInputError("method 必须是 GET、POST、PATCH 或 DELETE")
    argv = [method, _required_text(args, "path")]
    body = args.get("body")
    if body is not None:
        if not isinstance(body, (dict, list)):
            raise ToolInputError("body 必须是 JSON 对象")
        argv.append(json.dumps(body, ensure_ascii=False))
    return argv, None


def _build_doctor(_args: dict[str, Any]) -> tuple[list[str], str | None]:
    return ["doctor"], None


BUILDERS = {
    "show": _build_show,
    "ls": _build_ls,
    "find": _build_find,
    "add": _build_add,
    "move": _build_move,
    "comment": _build_comment,
    "edit": _build_edit,
    "api": _build_api,
    "doctor": _build_doctor,
}


def run_tb(argv: list[str], stdin_text: str | None = None) -> tuple[int, str, str]:
    if not TB.is_file():
        return 2, "", f"找不到 tb 客户端：{TB}"
    command = [sys.executable, str(TB), *argv]
    try:
        if stdin_text is None:
            completed = subprocess.run(
                command,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=TB_TIMEOUT,
                check=False,
            )
        else:
            completed = subprocess.run(
                command,
                input=stdin_text,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=TB_TIMEOUT,
                check=False,
            )
    except subprocess.TimeoutExpired:
        return 4, "", f"tb 在 {TB_TIMEOUT}s 内没有返回"
    except OSError as error:
        return 2, "", f"无法启动 tb：{error}"
    return completed.returncode, completed.stdout or "", completed.stderr or ""


def _tool_error(message: str) -> dict[str, Any]:
    return {"content": [{"type": "text", "text": message}], "isError": True}


def call_tool(name: Any, arguments: Any) -> dict[str, Any]:
    builder = BUILDERS.get(name) if isinstance(name, str) else None
    if builder is None:
        return _tool_error(f"未知工具：{name!r}")
    if not isinstance(arguments, dict):
        arguments = {}
    try:
        argv, stdin_text = builder(arguments)
    except ToolInputError as error:
        return _tool_error(str(error))

    code, stdout, stderr = run_tb(argv, stdin_text)
    if code != 0:
        message = stderr.strip() or stdout.strip() or f"tb 退出码 {code}"
        return _tool_error(message)

    text = stdout if stdout.strip() else stderr.strip() or "(无输出)"
    if stdout.strip() and stderr.strip():
        text = f"{text.rstrip()}\n\n[stderr]\n{stderr.strip()}"
    return {"content": [{"type": "text", "text": text}]}


def _send(message: dict[str, Any]) -> None:
    sys.stdout.write(json.dumps(message, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def _reply(message_id: Any, result: Any) -> None:
    _send({"jsonrpc": "2.0", "id": message_id, "result": result})


def _error(message_id: Any, code: int, message: str) -> None:
    _send({"jsonrpc": "2.0", "id": message_id, "error": {"code": code, "message": message}})


def handle(message: Any) -> None:
    if not isinstance(message, dict):
        _error(None, -32600, "invalid request")
        return
    method = message.get("method")
    if method is None:
        return  # a response from the client; nothing to answer
    message_id = message.get("id")
    if message_id is None:
        return  # notifications (initialized, cancelled) need no reply

    if method == "initialize":
        params = message.get("params") or {}
        requested = params.get("protocolVersion") if isinstance(params, dict) else None
        version = requested if requested in PROTOCOL_VERSIONS else PROTOCOL_VERSIONS[0]
        _reply(
            message_id,
            {
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": False}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
                "instructions": INSTRUCTIONS,
            },
        )
    elif method == "ping":
        _reply(message_id, {})
    elif method == "tools/list":
        _reply(message_id, {"tools": TOOLS})
    elif method == "tools/call":
        params = message.get("params") or {}
        if not isinstance(params, dict):
            _error(message_id, -32602, "params must be an object")
            return
        _reply(message_id, call_tool(params.get("name"), params.get("arguments")))
    else:
        _error(message_id, -32601, f"method not found: {method}")


def main() -> None:
    for stream in (sys.stdin, sys.stdout):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is not None:
            reconfigure(encoding="utf-8")
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            message = json.loads(line)
        except json.JSONDecodeError as error:
            _error(None, -32700, f"parse error: {error.msg}")
            continue
        # Keep the server alive for the next call.
        try:
            handle(message)
        except Exception as error:  # noqa: BLE001
            message_id = message.get("id") if isinstance(message, dict) else None
            _error(message_id, -32603, f"internal error: {error}")


if __name__ == "__main__":
    main()
