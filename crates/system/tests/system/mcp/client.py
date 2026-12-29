import asyncio
import contextlib
import os
import secrets

import httpx2
from mcp import Client
from mcp.client.streamable_http import streamable_http_client

ERAS = {"auto": "2026-07-28", "legacy": "2025-11-25"}
TOOLS = {"keel_find", "keel_describe", "keel_read"}
CHANGE = "keel_change"
BACKUP = "backup.create"
BACKUP_KEY = "client-backup-1"
LISTING = "keel.account.list"
CLOSED = "auth.token.list"
UNAVAILABLE = "keel.error.assistant.unavailable"
FOREIGN_ORIGIN = "https://foreign.invalid"
PATIENCE = 30


class Failed(Exception):
    pass


def check(held, what):
    if not held:
        raise Failed(what)


@contextlib.asynccontextmanager
async def connected(url, token, mode, statuses, origin=None):
    headers = {"Authorization": f"Bearer {token}"}
    if origin is not None:
        headers["Origin"] = origin

    async def record(response):
        statuses.append(response.status_code)

    async with httpx2.AsyncClient(
        headers=headers, timeout=PATIENCE, trust_env=False, event_hooks={"response": [record]}
    ) as http:
        transport = streamable_http_client(url, http_client=http)
        async with Client(transport, mode=mode, read_timeout_seconds=PATIENCE) as client:
            yield client


async def answered(client, tool, arguments):
    result = await client.call_tool(tool, arguments)
    check(not result.is_error, f"{tool} {arguments} answered an error: {result.structured_content}")
    return result.structured_content["data"]


async def reads(url, token, mode, account, parent):
    statuses = []
    async with connected(url, token, mode, statuses) as client:
        version = client.protocol_version
        check(version == ERAS[mode], f"{mode} negotiated {version}")

        tools = {tool.name for tool in (await client.list_tools()).tools}
        check(tools == TOOLS, f"the tools are {tools}")

        found = await answered(client, "keel_find", {"query": "account list"})
        names = [row["function"] for row in found["functions"]]
        check(LISTING in names, f"keel_find gave {names}")

        described = await answered(client, "keel_describe", {"function": LISTING})
        check(described["function"] == LISTING and described["kind"] == "list", f"described {described}")
        check("pageSize" in described["params"]["properties"], f"the params are {described['params']}")

        page = await answered(client, "keel_read", {"function": LISTING, "params": {"pageSize": 100}})
        row = next((row for row in page["data"] if row["id"] == account), None)
        check(row is not None, f"the account {account} is not among {page['data']}")
        check(row["kind"] == "user" and row["parentId"] == parent, f"the row is {row}")

        closed = await client.call_tool("keel_read", {"function": CLOSED})
        check(closed.is_error, f"{CLOSED} answered {closed.structured_content}")
        check(closed.structured_content["key"] == UNAVAILABLE, f"{CLOSED} refused {closed.structured_content}")
    check(set(statuses) <= {200, 202}, f"{mode} met the statuses {statuses}")


async def backs_up(url, token, mode):
    statuses = []
    async with connected(url, token, mode, statuses) as client:
        tools = {tool.name for tool in (await client.list_tools()).tools}
        check(tools == TOOLS | {CHANGE}, f"the tools with the right to change are {tools}")

        arguments = {"function": BACKUP, "idempotencyKey": BACKUP_KEY}
        first = await answered(client, CHANGE, arguments)
        again = await answered(client, CHANGE, arguments)
        check(again == first, f"the repeat answered {again}, not {first}")
    check(set(statuses) <= {200, 202}, f"{mode} met the statuses {statuses}")
    return first["task"]["id"]


async def turned_away(url, token, mode, status, origin=None):
    statuses = []
    try:
        async with connected(url, token, mode, statuses, origin):
            pass
    except Exception as error:
        check(set(statuses) == {status}, f"{mode} expected {status}, met {statuses}: {error!r}")
        return
    raise Failed(f"{mode} connected where {status} was expected, met {statuses}")


async def main():
    url = os.environ["KEEL_MCP_URL"]
    token = os.environ["KEEL_MCP_TOKEN"]
    account = os.environ["KEEL_MCP_ACCOUNT"]
    parent = os.environ["KEEL_MCP_PARENT"]
    change_token = os.environ["KEEL_MCP_CHANGE_TOKEN"]
    tasks = set()
    for mode, version in ERAS.items():
        await reads(url, token, mode, account, parent)
        tasks.add(await backs_up(url, change_token, mode))
        await turned_away(url, f"kmt_{secrets.token_hex(24)}", mode, 401)
        await turned_away(url, token, mode, 403, FOREIGN_ORIGIN)
        print(f"passed {mode} {version}", flush=True)
    check(len(tasks) == 1, f"one key started the tasks {tasks}")


asyncio.run(main())
