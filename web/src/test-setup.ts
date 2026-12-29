import { loadLanguage } from '@/lib/i18n';

// Polyfill native <dialog> & Popover API methods missing in jsdom.
if (typeof HTMLDialogElement !== 'undefined') {
  if (typeof HTMLDialogElement.prototype.showModal !== 'function') {
    HTMLDialogElement.prototype.showModal = function showModal() {
      this.setAttribute('open', '');
    };
  }
  if (typeof HTMLDialogElement.prototype.close !== 'function') {
    HTMLDialogElement.prototype.close = function close() {
      this.removeAttribute('open');
      this.dispatchEvent(new Event('close'));
    };
  }
}

if (typeof HTMLElement !== 'undefined') {
  const openPopovers = new WeakSet<HTMLElement>();
  const dispatchToggle = (el: HTMLElement, newState: 'open' | 'closed') => {
    const oldState = newState === 'open' ? 'closed' : 'open';
    el.dispatchEvent(new ToggleEvent('toggle', { newState, oldState }));
  };
  if (typeof HTMLElement.prototype.showPopover !== 'function') {
    HTMLElement.prototype.showPopover = function showPopover() {
      if (!openPopovers.has(this)) {
        openPopovers.add(this);
        this.dataset.popoverOpen = 'true';
        this.style.display = 'block';
        dispatchToggle(this, 'open');
      }
    };
  }
  if (typeof HTMLElement.prototype.hidePopover !== 'function') {
    HTMLElement.prototype.hidePopover = function hidePopover() {
      if (openPopovers.has(this)) {
        openPopovers.delete(this);
        delete this.dataset.popoverOpen;
        this.style.display = '';
        dispatchToggle(this, 'closed');
      }
    };
  }
  if (typeof HTMLElement.prototype.togglePopover !== 'function') {
    HTMLElement.prototype.togglePopover = function togglePopover(force?: boolean) {
      const next = force ?? !openPopovers.has(this);
      if (next) this.showPopover();
      else this.hidePopover();
      return next;
    };
    if (typeof document !== 'undefined') {
      document.addEventListener('click', (e) => {
        const btn = (e.target as Element | null)?.closest?.('button[popovertarget]');
        const id = btn?.getAttribute('popovertarget');
        const target = id ? document.getElementById(id) : null;
        if (target) target.togglePopover();
      });
    }
  }
}

await Promise.all([loadLanguage('zh-CN', 'all'), loadLanguage('en-US', 'all')]);
