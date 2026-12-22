'use client';
import { LOCALE_NAMES, LOCALES, useLocale, useT } from '@/lib/i18n';
import { Menu } from './ui/menu';

/** Language choice by the names of the languages themselves. */
export function LanguageMenu() {
  const [locale, change] = useLocale(), tx = useT();
  return <Menu label={tx('language')} icon="globe" items={LOCALES.map((l) => ({ label: LOCALE_NAMES[l], icon: l === locale ? 'check' : undefined, run: () => change(l) }))}><span className="lang-name">{LOCALE_NAMES[locale]}</span></Menu>;
}
