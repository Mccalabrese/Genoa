// website/astro.config.mjs
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import mermaid from 'astro-mermaid';
import starlightLlmsTxt from 'starlight-llms-txt';

export default defineConfig({
  site: 'https://mccalabrese.github.io',
  base: '/Genoa',
  integrations: [
    mermaid({ autoTheme: true }),
    starlight({
      title: 'Genoa',
      logo: { src: './src/assets/logo.svg', alt: '' },
      components: {
        Header: './src/components/Header.astro',
        Hero: './src/components/Hero.astro',
      },
      description:
        'Lean, security-conscious Rust tooling for a maintainable Arch Linux desktop.',
      customCss: ['./src/styles/custom.css'],
      social: [
        { icon: 'github', label: 'GitHub', href: 'https://github.com/Mccalabrese/Genoa' },
      ],
      plugins: [starlightLlmsTxt()],
      sidebar: [
        { label: 'Home', link: '/' },
        { label: 'About Genoa', slug: 'about' },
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
