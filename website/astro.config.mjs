// website/astro.config.mjs
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import mermaid from 'astro-mermaid';
import starlightLlmsTxt from 'starlight-llms-txt';

function projectMarkdown({ source }) {
  // Skip the GitHub header and remote badges until the README's content marker.
  const marker = '<!-- Genoa website content starts here -->';
  let inHeader = source.includes(marker);
  return {
    name: 'genoa-docs',
    html(node, ctx) {
      if (!inHeader) return;
      if (node.value.includes(marker)) inHeader = false;
      ctx.removeNode(node);
    },
    link(node, ctx) {
      if (node.url === 'https://github.com/genoa-linux/Genoa/blob/main/SECURITY.md') {
        ctx.setProperty(node, 'url', '/Genoa/security/');
      }
    },
  };
}

export default defineConfig({
  site: 'https://genoa-linux.github.io',
  base: '/Genoa',
  integrations: [
    {
      name: 'genoa-docs',
      hooks: {
        'astro:config:setup'({ config }) {
          config.markdown.processor.options.mdastPlugins.push(projectMarkdown);
        },
      },
    },
    mermaid({ autoTheme: true }),
    starlight({
      title: 'Genoa',
      favicon: '/favicon.png',
      logo: { src: './src/assets/logo.svg', alt: '' },
      components: {
        Header: './src/components/Header.astro',
        Hero: './src/components/Hero.astro',
      },
      description:
        'Genoa sets up Niri, Sway and GNOME on Arch Linux. All three Wayland sessions share one user profile, GNOME applications and calendar data. Genoa provides signed updates and session locking.',
      customCss: ['./src/styles/custom.css'],
      social: [
        { icon: 'github', label: 'GitHub', href: 'https://github.com/genoa-linux/Genoa' },
        { icon: 'x.com', label: 'Genoa on X', href: 'https://x.com/GenoaLinux' },
        { icon: 'discord', label: 'Genoa on Discord', href: 'https://discord.gg/nF6uqfTYYw' },
        { icon: 'reddit', label: 'Genoa on Reddit', href: 'https://www.reddit.com/r/GenoaLinux/' },
      ],
      plugins: [starlightLlmsTxt()],
      sidebar: [
        { label: 'Home', link: '/' },
        { label: 'About Genoa', slug: 'about' },
        { label: 'Security policy', slug: 'security' },
        {
          label: 'Getting Started',
          items: [{ autogenerate: { directory: 'start' } }],
        },
        {
          label: 'Technical Reference',
          items: [{ autogenerate: { directory: 'reference' } }],
        },
        {
          label: 'Contributing',
          items: [{ autogenerate: { directory: 'contributing' } }],
        },
      ],
    }),
  ],
});
