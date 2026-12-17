import type { TFunction } from 'i18next';
import { i18n } from '@/lib/i18n';
import type {
  DriverCategory,
  LocalizedProviderSchema,
  ProviderSchema,
  SchemaField,
} from '@/lib/types';

export type DriverSchemasCatalog =
  ProviderSchema[] | Partial<Record<DriverCategory, ProviderSchema[]>>;

export type DriverSchemaScope = DriverCategory | 'storage';

export const extractDriverSchemas = (
  raw: DriverSchemasCatalog | undefined,
  category: DriverCategory,
): ProviderSchema[] =>
  Array.isArray(raw)
    ? raw.filter((s) => !s.category || s.category === category)
    : (raw?.[category] ?? []);

const tx = (
  t: TFunction,
  language: string,
  keys: string[],
  fallback?: string,
): string | undefined =>
  t(keys, { lng: language, fallbackLng: false, defaultValue: '' }) || fallback;

function fieldKeys(scope: string, provider: string, name: string, suffix: string) {
  return [
    `drivers.${scope}.${provider}.fields.${name}.${suffix}`,
    `drivers.common.${scope}.fields.${name}.${suffix}`,
    `drivers.common.fields.${name}.${suffix}`,
  ];
}

function localizeField(
  t: TFunction,
  language: string,
  scope: string,
  provider: string,
  f: SchemaField,
): SchemaField {
  return {
    ...f,
    label: tx(t, language, fieldKeys(scope, provider, f.name, 'label'), f.label) ?? f.label,
    description: undefined,
    placeholder: tx(t, language, fieldKeys(scope, provider, f.name, 'placeholder'), f.placeholder),
    options: f.options?.map((opt) => {
      const k = opt.value === '' ? '_empty' : opt.value;
      return {
        ...opt,
        label:
          tx(t, language, fieldKeys(scope, provider, f.name, `options.${k}`), opt.label) ??
          opt.label,
      };
    }),
  };
}

export function localizeProviderSchemas(
  schemas: readonly ProviderSchema[],
  t: TFunction,
  scopeOverride?: DriverSchemaScope,
  language: string = i18n.language,
): LocalizedProviderSchema[] {
  return schemas.map((s) => {
    const scope = scopeOverride || s.category || 'storage';
    const name =
      tx(t, language, [`drivers.${scope}.${s.provider}.name`], s.name || s.label || s.provider) ??
      s.name ??
      s.provider;
    return {
      ...s,
      name,
      label: name,
      description: undefined,
      fields: s.fields.map((f) => localizeField(t, language, scope, s.provider, f)),
    };
  });
}
