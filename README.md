<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="misc/logo/banner-dark-theme.svg">
    <img src="misc/logo/banner-light-theme.svg" alt="dbdcx" width="180">
  </picture>
</p>
<p align="center"><strong>YAML</strong></p>

---

A [dbdcx](https://github.com/dbdcx/dbdc-extension-sdk) extension that reads YAML files into tables and queries YAML
texts, a port of the yaml extension of DuckDB: `read_yaml(source)` returns the rows of YAML files, `yaml_extract`,
`yaml_to_json` and others take YAML apart. [More](docs/yaml.md).

```sh
bazel build -c opt //:yaml   # bazel-bin/yaml.wasm
bazel test //...
```

`dbdcx.yaml` declares the extension. A tag `v<version>` publishes a signed release, with the workflow of the SDK.
