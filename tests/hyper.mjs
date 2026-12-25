// The functions in Hyper: SQL on the hyperdb-wasm of the SDK, which installs the extension like an application does.

export default ({ sql, files, assertEqual }) => {
    describe('yaml in Hyper', () => {
        it('reads files', async () => {
            const [a, b] = await files({ 'a.yaml': 'name: Ada\nage: 36\n', 'b.yaml': 'name: Grace\nage: 85\n' });
            const { columns, rows } = await sql(`SELECT * FROM read_yaml(ARRAY['${a}', '${b}']) ORDER BY name`);
            assertEqual(columns, ['name', 'age'], 'the columns');
            assertEqual(rows, [['Ada', '36'], ['Grace', '85']], 'the rows of both');
        });

        it('extracts values by path', async () => {
            const { rows } = await sql(`
                SELECT yaml_extract_string(config, '$.server.host')
                FROM (VALUES ('server: {host: db1, port: 5432}'), (NULL)) AS t(config)
                ORDER BY 1 NULLS LAST`);
            assertEqual(rows, [['db1'], [null]], 'the hosts');
        });

        it('converts YAML to JSON and back', async () => {
            const { rows } = await sql(`
                SELECT (yaml_to_json(text) ->> 'name'), json_to_yaml(yaml_to_json(text))
                FROM (VALUES ('name: Grace')) AS t(text)`);
            assertEqual(rows, [['Grace', '{name: Grace}']], 'a field of the JSON, and the YAML');
        });
    });
};
