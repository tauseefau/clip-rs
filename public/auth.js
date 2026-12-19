// Loaded by every page before its module script. A no-op unless the page was opened with ?token=.
{
  const url = new URL(location.href);
  const fromUrl = url.searchParams.get('token');
  if (fromUrl) {
    localStorage.setItem('clip.token', fromUrl);
    url.searchParams.delete('token');
    history.replaceState(null, '', url); // keep it out of history and the Copy link button
  }
  const token = localStorage.getItem('clip.token');
  if (token) {
    const nativeFetch = window.fetch;
    window.fetch = (input, init = {}) => nativeFetch(input, { ...init, headers: { ...init.headers, 'x-clip-token': token } });
  }
}

// Update alert: the server asks GitHub at most once a day; show a slim banner when a newer Kinemara exists.
addEventListener('DOMContentLoaded', async () => {
  try {
    const u = await (await fetch('/api/update')).json();
    if (!u.newer || localStorage.getItem('kinemara.update.dismissed') === u.latest) return;
    const bar = document.createElement('div');
    bar.className = 'update-banner';
    bar.setAttribute('role', 'status');
    const text = document.createElement('span');
    text.textContent = `Kinemara ${u.latest} is available (you have ${u.current}).`;
    const link = document.createElement('a');
    link.href = u.url; link.target = '_blank'; link.rel = 'noopener'; link.textContent = 'Download';
    const close = document.createElement('button');
    close.type = 'button'; close.textContent = 'Dismiss';
    close.addEventListener('click', () => { localStorage.setItem('kinemara.update.dismissed', u.latest); bar.remove(); });
    bar.append(text, link, close);
    document.body.prepend(bar);
  } catch { /* offline or blocked: no banner */ }
});
