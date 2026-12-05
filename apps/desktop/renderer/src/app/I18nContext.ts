import { createContext, useContext } from 'react';
import { createI18n } from '@peer-agent/i18n';

export const I18nContext = createContext(createI18n());

export function useDesktopI18n() {
  return useContext(I18nContext);
}
