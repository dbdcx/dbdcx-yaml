// The functions in a browser: the extension runs on the browser test host of the SDK, each instance in a Web Worker. The
// test loads the files of the native tests (tests/files.rs) and passes them as external sources. The host binds the
// arguments to the parameters of the manifest, in their types.

export default ({ run, scalar, server, assert, assertEqual }) => {
    const load = async path => {
        const response = await fetch(`${server}/${path}`);
        return { path, content: new Uint8Array(await response.arrayBuffer()) };
    };
    const read = async (name, files, ...args) =>
        run({ name, arguments: [await Promise.all(files.map(load)), ...args] });

    describe('read_yaml', () => {
        it('reads the rows of a file', async () => {
            const result = await read('read_yaml', ['simple.yaml']);
            assertEqual(result.columns, ['name', 'age', 'is_active'], 'the columns are known when the query is planned');
            assertEqual(result.rows, [['John', '30', 'true']], 'the rows');
            assertEqual(result.liveExternalSources, 0, 'the extension dropped every reader');
        });

        it('reads several files, also without random access', async () => {
            const files = await Promise.all(['multi_basic.yaml', 'sequence_basic.yaml'].map(load));
            files[1] = { ...files[1], sequential: true };
            const { columns, rows } = await run({ name: 'read_yaml', arguments: [files] });
            assertEqual(columns, ['id', 'name', 'age'], 'the columns of both');
            const names = rows.map(([, name]) => name).sort();
            assertEqual(names, ['Bob', 'Bob', 'Jane', 'Jane', 'John', 'John'], 'the rows of both');
        });

        it('takes options in their types', async () => {
            const { rows } = await read('read_yaml', ['records_nested.yaml'], true, null, 'data.items');
            assertEqual(rows, [['1', 'first'], ['2', 'second'], ['3', 'third']], 'the records');
            const sample = await read('read_yaml', ['multi_basic.yaml'], false, null, null, 'first', null, null, null, 10000);
            assertEqual(sample.rows, [['1', 'John']], 'the first document, as text');
        });

        it('rejects a value of another type', async () => {
            const error = await read('read_yaml', ['simple.yaml'], 'true').then(
                () => 'no error',
                e => e.message,
            );
            assert(error.includes('argument 2 of read_yaml, auto_detect, is Utf8 and not Boolean'), error);
        });

        it('reports errors', async () => {
            const error = await read('read_yaml', ['invalid.yaml']).then(
                () => 'no error',
                e => e.message,
            );
            assert(error.includes('Error parsing YAML file'), error);
        });
    });

    describe('read_yaml_frontmatter', () => {
        it('reads the frontmatter of Markdown files', async () => {
            const posts = ['frontmatter/post1.md', 'frontmatter/post2.md', 'frontmatter/post3.md'];
            const { columns, rows } = await read('read_yaml_frontmatter', posts);
            const titles = rows.map(row => row[columns.indexOf('title')]).sort();
            assertEqual(titles, ['My First Blog Post', 'Second Post', 'Third Post'], 'a row for each file');
            const category = rows.map(row => row[columns.indexOf('category')]);
            assert(category.includes('tutorials') && category.filter(c => c === null).length === 2, 'jagged keys');
        });
    });

    describe('parse_yaml', () => {
        it('parses a text', async () => {
            const result = await run({ name: 'parse_yaml', arguments: ['- name: Alice\n  score: 95\n- name: Bob\n  score: 87'] });
            assertEqual(result.columns, ['name', 'score'], 'the columns');
            assertEqual(result.rows, [['Alice', '95'], ['Bob', '87']], 'the rows');
        });

        it('unnests maps and sequences', async () => {
            const each = await run({ name: 'yaml_each', arguments: ['{a: 1, b: [x, y], c: "2"}'] });
            assertEqual(each.rows, [['a', '1'], ['b', '[x, y]'], ['c', '"2"']], 'the entries');
            const elements = await run({ name: 'yaml_array_elements', arguments: ['[1, {k: v}]'] });
            assertEqual(elements.rows, [['1'], ['{k: v}']], 'the items');
        });
    });

    describe('scalar functions', () => {
        it('extract values by path', async () => {
            const config = 'server: {host: db1, port: 5432}\nfeatures: [logging, metrics]';
            const { results } = await scalar({
                name: 'yaml_extract_string',
                rows: [
                    [config, '$.server.host'],
                    [config, '$.features'],
                    [config, '$.missing'],
                    [null, '$.server'],
                ],
            });
            assertEqual(results, ['db1', '[logging, metrics]', null, null], 'a result for each row, in order');
        });

        it('check and describe YAML', async () => {
            const valid = await scalar({ name: 'yaml_valid', rows: [['a: 1'], ['[unclosed'], ['']] });
            assertEqual(valid.results, ['true', 'false', 'false'], 'whether each text is YAML');
            const length = await scalar({ name: 'yaml_array_length', rows: [['[1, 2, 3]'], ['{a: [x]}']] });
            assertEqual(length.results, ['3', null], 'a bigint, without a path');
        });

        it('convert YAML to JSON', async () => {
            const { results } = await scalar({ name: 'yaml_to_json', rows: [['name: Alice\nage: 30']] });
            assertEqual(results, ['{"name":"Alice","age":30}'], 'the JSON');
        });

        it('format YAML with an indent that is an integer', async () => {
            const options = { name: 'format_yaml', rows: [['{a: {b: 1}}']] };
            const { results } = await scalar({ ...options, constants: ['block', null, 4] });
            assertEqual(results, ['a:\n    b: 1'], 'indented by 4');
            const error = await scalar({ ...options, constants: ['block', null, '4'] }).then(
                () => 'no error',
                e => e.message,
            );
            assert(error.includes('argument 4 of format_yaml, indent, is Utf8 and not Int64'), error);
        });
    });
};
