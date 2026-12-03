# Route A/B spike (docs/js/home-assistant.md): records WebSocket replies of a TEST Home Assistant.
# Runs inside the test container (it has aiohttp): docker exec -i eb-ha python3 /config/ws_call.py RT < msgs.json
# RT is a refresh token for client id http://localhost:18123/. Prints [[sent, [replies...]], ...];
# each message gets an id, and replies are collected for 1.5 s after each send.
import asyncio, json, sys, aiohttp
H = "http://localhost:8123"
async def main():
    rt = sys.argv[1]; msgs = json.load(sys.stdin)
    async with aiohttp.ClientSession() as s:
        r = await s.post(H + "/auth/token", data={"grant_type": "refresh_token", "refresh_token": rt, "client_id": "http://localhost:18123/"})
        at = (await r.json())["access_token"]
        async with s.ws_connect(H + "/api/websocket", max_msg_size=0) as ws:
            await ws.receive_json(); await ws.send_json({"type": "auth", "access_token": at}); await ws.receive_json()
            out = []
            for i, m in enumerate(msgs, 1):
                m = dict(m, id=i); await ws.send_json(m); got = []
                try:
                    while True:
                        x = await asyncio.wait_for(ws.receive(), 1.5)
                        got.append(x.data)
                except asyncio.TimeoutError: pass
                out.append([m, got])
            print(json.dumps(out))
asyncio.run(main())
