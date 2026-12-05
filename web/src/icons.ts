// 1.6px-stroke line icons on a 20px grid. Decorative: always aria-hidden.
const paths: Record<string, string> = {
  today: '<circle cx="10" cy="10" r="6.4"/><path d="M10 6.4V10l2.4 1.6"/>',
  calendar: '<rect x="3.2" y="4.4" width="13.6" height="12" rx="2.6"/><path d="M3.2 8.4h13.6M7 2.8v3M13 2.8v3"/>',
  tasks: '<rect x="3.4" y="3.4" width="13.2" height="13.2" rx="3.4"/><path d="m7 10.2 2.1 2.1L13.2 8"/>',
  projects: '<path d="M3.2 6.2c0-1 .8-1.8 1.8-1.8h3l1.6 1.8H15c1 0 1.8.8 1.8 1.8v6.6c0 1-.8 1.8-1.8 1.8H5c-1 0-1.8-.8-1.8-1.8Z"/>',
  chat: '<path d="M4 5.6c0-1.1.9-2 2-2h8c1.1 0 2 .9 2 2v6c0 1.1-.9 2-2 2H9l-3.6 2.8v-2.8H6c-1.1 0-2-.9-2-2Z"/>',
  admin: '<path d="M10 2.8 16 5v4.6c0 3.6-2.6 6.3-6 7.6-3.4-1.3-6-4-6-7.6V5Z"/><path d="m7.6 10 1.7 1.7 3.2-3.4"/>',
  plus: '<path d="M10 4.5v11M4.5 10h11"/>',
  refresh: '<path d="M15.6 9.2a5.6 5.6 0 1 0-1.4 4.6"/><path d="M15.8 4.6v4.6h-4.6"/>',
  search: '<circle cx="9" cy="9" r="5"/><path d="m12.8 12.8 3.6 3.6"/>',
  left: '<path d="m12 4.6-5.4 5.4 5.4 5.4"/>',
  right: '<path d="m8 4.6 5.4 5.4L8 15.4"/>',
  close: '<path d="m5.4 5.4 9.2 9.2M14.6 5.4l-9.2 9.2"/>',
  pin: '<path d="M10 17s5-4.6 5-8.6a5 5 0 0 0-10 0c0 4 5 8.6 5 8.6Z"/><circle cx="10" cy="8.4" r="1.8"/>',
  sun: '<circle cx="10" cy="10" r="3.4"/><path d="M10 2.6v1.6M10 15.8v1.6M2.6 10h1.6M15.8 10h1.6M4.8 4.8l1.1 1.1M14.1 14.1l1.1 1.1M4.8 15.2l1.1-1.1M14.1 5.9l1.1-1.1"/>',
  moon: '<path d="M15.8 12.4A6.4 6.4 0 0 1 7.6 4.2a6.4 6.4 0 1 0 8.2 8.2Z"/>',
  auto: '<circle cx="10" cy="10" r="6.4"/><path d="M10 3.6v12.8A6.4 6.4 0 0 0 10 3.6Z" fill="currentColor" stroke="none"/>',
  logout: '<path d="M8 4H5.4c-.8 0-1.4.6-1.4 1.4v9.2c0 .8.6 1.4 1.4 1.4H8M12.4 6.6 15.8 10l-3.4 3.4M15.8 10H8"/>',
  link: '<path d="M8.6 11.4a3 3 0 0 0 4.2 0l2.4-2.4a3 3 0 0 0-4.2-4.2l-.8.8M11.4 8.6a3 3 0 0 0-4.2 0l-2.4 2.4a3 3 0 0 0 4.2 4.2l.8-.8"/>',
  send: '<path d="M16.4 3.6 3.6 9l5.2 2.2L11 16.4Z"/><path d="m8.8 11.2 3.4-3.4"/>',
  trash: '<path d="M4.4 6h11.2M8 6V4.4h4V6M6 6l.6 10h6.8L14 6"/>',
  edit: '<path d="m12.6 4.2 3.2 3.2-8.6 8.6H4v-3.2Z"/>',
  filter: '<path d="M3.6 5h12.8M6 10h8M8.4 15h3.2"/>',
};

export function icon(name: keyof typeof paths | string, size = 20): string {
  return `<svg class="icon-svg" width="${size}" height="${size}" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${paths[name] ?? ""}</svg>`;
}

/** The Orialis halo mark: an orbit ring with a sun point, after the app icon. */
export function haloMark(size = 28): string {
  return `<svg class="halo-mark" width="${size}" height="${size}" viewBox="0 0 32 32" aria-hidden="true"><defs><linearGradient id="halo-g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="var(--ice)"/><stop offset=".55" stop-color="var(--lilac)"/><stop offset="1" stop-color="var(--sun)"/></linearGradient></defs><circle cx="16" cy="16" r="10.5" fill="none" stroke="url(#halo-g)" stroke-width="2.4"/><ellipse cx="16" cy="16" rx="14" ry="5.2" transform="rotate(-32 16 16)" fill="none" stroke="url(#halo-g)" stroke-width="1.2" opacity=".7"/><circle cx="26" cy="7.4" r="2.2" fill="var(--sun)"/></svg>`;
}

/** Large, fine-lined version of the halo for the sign-in sky. */
export function haloArt(): string {
  return `<svg viewBox="0 0 200 200" width="460" height="460" aria-hidden="true"><defs><linearGradient id="halo-art" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="var(--ice)"/><stop offset=".55" stop-color="var(--lilac)"/><stop offset="1" stop-color="var(--sun)"/></linearGradient></defs><circle cx="100" cy="100" r="58" fill="none" stroke="url(#halo-art)" stroke-width="1.6"/><circle cx="100" cy="100" r="74" fill="none" stroke="url(#halo-art)" stroke-width=".5" opacity=".45" stroke-dasharray="1 4"/><ellipse cx="100" cy="100" rx="92" ry="30" transform="rotate(-32 100 100)" fill="none" stroke="url(#halo-art)" stroke-width=".9" opacity=".75"/><circle cx="157" cy="49" r="5" fill="var(--sun)"/><circle cx="157" cy="49" r="11" fill="var(--sun)" opacity=".12"/></svg>`;
}
