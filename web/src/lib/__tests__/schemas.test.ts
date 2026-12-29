import { describe, expect, it } from 'vitest';
import { z } from 'zod/v4-mini';
import type { DriverCategory, ProviderSchema } from '@/lib/api';
import { extractDriverSchemas } from '@/lib/driver-i18n';
import {
  ProviderSchemaZod,
  SCHEMA_FIELD_TYPES,
  SchemaFieldSchema,
  SchemaFieldTypeSchema,
} from '@/lib/schemas';

const StorageSchemasContract = z.array(ProviderSchemaZod);

const DriverCategoryListContract = (category: DriverCategory) =>
  z.array(
    ProviderSchemaZod.check(
      z.refine(
        (s) => !s.category || s.category === category,
        `Driver schema category does not match "${category}"`,
      ),
    ),
  );

describe('strict schema contract validation & fuzz rejection (Zod)', () => {
  it('accepts all 11 canonical SchemaFieldTypes in storage and driver schemas', () => {
    const fields = SCHEMA_FIELD_TYPES.map((type, i) => ({
      name: `field_${i}`,
      label: `Field ${type}`,
      type: SchemaFieldTypeSchema.parse(type),
      required: i % 2 === 0,
      ...(type === 'select' ? { options: [{ label: 'Opt A', value: 'a' }] } : {}),
    }));
    for (const f of fields) expect(SchemaFieldSchema.safeParse(f).success).toBe(true);
    const storages = StorageSchemasContract.parse([
      { provider: 's3', name: 'S3 Compatible', description: 'Object storage', fields },
    ]);
    expect([storages.length, storages[0]?.name, storages[0]?.fields.map((f) => f.type)]).toEqual([
      1,
      'S3 Compatible',
      [...SCHEMA_FIELD_TYPES],
    ]);
    const ai: ProviderSchema[] = [
      {
        provider: 'gemini',
        category: 'ai',
        name: 'Google Gemini (Nano Banana)',
        label: 'Google Gemini (Nano Banana)',
        fields: [{ name: 'api_key', label: 'Gemini API Key', type: 'password', required: true }],
      },
    ];
    expect([
      DriverCategoryListContract('ai').parse(extractDriverSchemas({ ai }, 'ai')).length,
      DriverCategoryListContract('ai').parse(extractDriverSchemas(ai, 'ai')).length,
    ]).toEqual([1, 1]);
  });

  it('rejects every malformed or legacy fallback shape with Zod errors', () => {
    const loc = (fields: unknown) => [{ provider: 'local', name: 'Local', fields }];
    const cases: unknown[] = [
      { local: { fields: [] } },
      null,
      ['not-an-object'],
      [{ name: 'No Provider', fields: [] }],
      [{ provider: 'local', fields: [] }],
      loc({}),
      loc(['bad']),
      loc([{ label: 'L', type: 'text' }]),
      loc([{ name: 'k', type: 'text' }]),
      loc([{ name: 'k', label: 'K', type: 'color' }]),
      loc([{ name: 'k', label: 'K', type: 'select', options: [{ label: 'OnlyLabel' }] }]),
    ];
    for (const payload of cases) {
      expect(StorageSchemasContract.safeParse(payload).success, JSON.stringify(payload)).toBe(
        false,
      );
    }
    expect(extractDriverSchemas({}, 'ai')).toEqual([]);
    expect(
      DriverCategoryListContract('sms').safeParse([
        { provider: 'smtp', category: 'mail', name: 'SMTP', fields: [] },
      ]).success,
    ).toBe(false);
  });
});
