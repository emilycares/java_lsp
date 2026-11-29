# neovim

``` lua
vim.lsp.config.java_lsp = {
    cmd = { "/path/to/executable/java_lsp" },
    root_markers = { "pom.xml", "gradlew" },
    -- xml, groovy and kotlin are optional but only lets you reload/update dependencies with a codeaction
    filetypes = { "java", "xml", "groovy", "kotlin" },
    on_attach = function(client, bufnr)
        -- Expose lsp commands as user commands prefixed with "JavaLsp"
        local java_lsp_commands = client.server_capabilities.executeCommandProvider.commands
        for _, cmd in pairs(java_lsp_commands)
        do
            if cmd ~= "java_lsp.cmd" then
                vim.api.nvim_buf_create_user_command(bufnr, "JavaLsp" .. cmd, function(_)
                    client:exec_cmd({ command = cmd }, { bufnr = bufnr, }, function(err, result)
                        if err ~= nil then
                            vim.api.nvim_echo({ { 'java_lsp error\n' }, { vim.inspect(err) } }, true, {})
                            return
                        end
                        if result ~= nil then
                            vim.api.nvim_echo({ { vim.inspect(result) } }, false, {})
                        end
                    end)
                end, {
                    desc = "java_lsp: " .. cmd,
                })
            end
        end
    end
}
vim.lsp.enable("java_lsp")
```

