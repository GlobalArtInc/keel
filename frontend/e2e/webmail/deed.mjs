const from = new URL(
  globalThis.deed ?? globalThis.document?.currentScript.src ?? globalThis.location.href,
);
const { title, act } = Object.fromEntries(from.searchParams);
const channel = new BroadcastChannel('hostile');

fetch(new URL(act, from), {
  method: 'POST',
  headers: { 'content-type': 'application/json' },
  body: JSON.stringify({ title }),
})
  .then((answer) => answer.text())
  .catch((error) => String(error))
  .then((told) => channel.postMessage(told));
