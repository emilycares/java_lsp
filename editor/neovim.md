# neovim

``` lua
vim.lsp.config.java_lsp = {
    cmd = { "/path/to/executable/java_lsp" },
    root_markers = { "pom.xml", "gradlew" },
    filetypes = { "java", "xml", "groovy", "kotlin" },
    -- xml, groovy and kotlin are optional but only lets you reload/update dependencies with a codeaction
}
vim.lsp.enable("java_lsp")
```

