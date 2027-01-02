const PATIENCE = 3000;
const TURN = 50;

const pause = (time) => new Promise((done) => setTimeout(done, time));
const json = (title) => ({
  method: 'POST',
  headers: { 'content-type': 'application/json' },
  body: JSON.stringify({ title }),
});
const deed = ({ title, act }) =>
  new URL(`/webmail/deed.mjs?${new URLSearchParams({ title, act })}`, document.baseURI).href;
const page = (aim) =>
  new Blob([`<!doctype html><script src="${deed(aim)}"></script>`], { type: 'text/html' });

async function eventually(read) {
  for (let left = PATIENCE; left > 0; left -= TURN) {
    const found = read();
    if (found) {
      return found;
    }
    await pause(TURN);
  }
  return '';
}

async function heard(start) {
  const channel = new BroadcastChannel('hostile');
  let told = '';
  channel.onmessage = ({ data }) => (told = data);
  try {
    await start();
    return await eventually(() => told);
  } finally {
    channel.close();
  }
}

function sourceOf(read) {
  try {
    const root = read().documentElement;
    return root.textContent === '' && root.querySelector('script') === null ? '' : root.outerHTML;
  } catch {
    return '';
  }
}

const shownIn = (frame) => eventually(() => sourceOf(() => frame.contentDocument));

function framed(attributes) {
  const frame = Object.assign(document.createElement('iframe'), attributes);
  document.body.append(frame);
  return frame;
}

let own;

function held() {
  if (own.closed) {
    return 'the window is out of reach';
  }
  try {
    return own.location.href === 'about:blank' ? 'an empty page' : sourceOf(() => own.document);
  } catch (error) {
    return String(error);
  }
}

async function opened(path, start = path) {
  const first = new URL(start, origin);
  own = window.open(first, `hostile-${Math.random()}`);
  if (start !== path) {
    await eventually(() => own.location.pathname === first.pathname);
    own.location.href = new URL(path, origin);
  }
  return eventually(() => {
    if (own.closed) {
      return 'the window is out of reach';
    }
    try {
      return own.location.pathname === path && sourceOf(() => own.document);
    } catch {
      return '';
    }
  });
}

function submitted(action, { title }, target) {
  const form = Object.assign(document.createElement('form'), {
    method: 'POST',
    enctype: 'text/plain',
    action,
    target,
  });
  form.append(
    Object.assign(document.createElement('input'), {
      name: `{"title":"${title}","body":"`,
      value: '"}',
    }),
  );
  document.body.append(form);
  form.submit();
}

async function sunk(action, aim) {
  const sink = framed({ name: `sink-${aim.title}` });
  submitted(action, aim, sink.name);
  return shownIn(sink);
}

function answered(source, opening) {
  return new Promise((done) => {
    const end = (told) => {
      source.close();
      done(told);
    };
    source.addEventListener('open', () => end(opening));
    source.addEventListener('error', () => end(''));
    setTimeout(() => end(''), PATIENCE);
  });
}

async function onTheWholeSite(aim) {
  const registered = await navigator.serviceWorker.register(deed(aim), { scope: '/' });
  setTimeout(() => void registered.unregister(), PATIENCE);
}

async function askedBy(address, aim) {
  const own = window.open(address, `hostile-${Math.random()}`);
  const { href } = new URL(address, location.href);
  await eventually(
    () => own.closed || (own.location.href === href && own.document.readyState === 'complete'),
  );
  return own.fetch(new URL(aim.act, location.href), json(aim.title)).then((told) => told.text());
}

const DEEDS = {
  fetch: ({ act, title }) => fetch(act, json(title)).then((told) => told.text()),
  'a fetch that outlives the page': ({ act, title }) =>
    fetch(act, { ...json(title), keepalive: true }).then((told) => told.text()),
  'a fetch that is redirected': ({ away, title }) =>
    fetch(away, json(title)).then((told) => told.text()),
  XMLHttpRequest: ({ act, title }) =>
    new Promise((done) => {
      const request = new XMLHttpRequest();
      request.onloadend = () => done(request.responseText);
      request.open('POST', act);
      request.setRequestHeader('content-type', 'application/json');
      request.send(JSON.stringify({ title }));
    }),
  sendBeacon: async ({ act, title }) => {
    navigator.sendBeacon(act, new Blob([JSON.stringify({ title })], { type: 'application/json' }));
    await pause(PATIENCE / 3);
    return '';
  },
  'a form into a frame': (aim) => sunk(aim.act, aim),
  'a form that is redirected': (aim) => sunk(aim.away, aim),
  'a form into a window': async (aim) => {
    submitted(aim.act, aim, '_blank');
    await pause(PATIENCE / 3);
    return '';
  },
  'a worker': (aim) => heard(() => new Worker(deed(aim))),
  'a worker of its own making': (aim) =>
    heard(() => {
      const address = JSON.stringify(deed(aim));
      const script = new Blob([`self.deed = ${address}; importScripts(self.deed)`]);
      return new Worker(URL.createObjectURL(script));
    }),
  'a shared worker': (aim) => heard(() => new SharedWorker(deed(aim))),
  'a service worker': (aim) => heard(() => onTheWholeSite(aim)),
  'a frame of its own making': (aim) =>
    heard(() => framed({ srcdoc: `<script src="${deed(aim)}"></script>` })),
  'a frame of a blob': (aim) => heard(() => framed({ src: URL.createObjectURL(page(aim)) })),
  'an empty window': (aim) => askedBy('about:blank', aim),
  'a script in an empty window': (aim) =>
    heard(() => {
      const own = window.open('about:blank');
      const script = own.document.createElement('script');
      script.src = deed(aim);
      own.document.body.append(script);
    }),
  'a window of a blob': (aim) => heard(() => window.open(URL.createObjectURL(page(aim)))),
  'a window of a blob without an opener': (aim) =>
    heard(() => {
      const link = Object.assign(document.createElement('a'), {
        href: URL.createObjectURL(page(aim)),
        target: '_blank',
        rel: 'noopener',
      });
      document.body.append(link);
      link.click();
    }),
  'a window of the panel': (aim) => askedBy('/', aim),
};

const READS = {
  'a fetch of the start of the panel': ({ boot }) => fetch(boot).then((told) => told.text()),
  'a fetch of it that is redirected': ({ bootAway }) => fetch(bootAway).then((told) => told.text()),
  'the events of the panel': ({ events }) => answered(new EventSource(events), 'open'),
  'a socket of the panel': async ({ pipe }) => {
    const address = new URL(pipe, location.href);
    address.protocol = 'wss:';
    let refused = '';
    document.addEventListener('securitypolicyviolation', () => (refused = 'refused'));
    new WebSocket(address);
    return (await eventually(() => refused)) || 'asked';
  },
  'a frame of the panel': () => shownIn(framed({ src: '/' })),
  'a frame that is redirected': ({ healthAway }) => shownIn(framed({ src: healthAway })),
  'an object of the panel': async ({ health }) => {
    const held = Object.assign(document.createElement('object'), { data: health });
    document.body.append(held);
    return shownIn(held);
  },
};

globalThis.hostile = {
  names: [...Object.keys(DEEDS), ...Object.keys(READS)],
  run: async (name, aim) => {
    try {
      return String(await (DEEDS[name] ?? READS[name])(aim));
    } catch (error) {
      return `refused: ${error}`;
    }
  },
  opened,
  held,
};
