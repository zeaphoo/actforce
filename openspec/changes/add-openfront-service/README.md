# add-openfront-service

新增独立进程 **元力场 OpenFront**（`actforce-openfront`）：ActForce 唯一面向公网的服务，
承载 widget 嵌入、外部 webhook 入站与访客实时通道；自带 SQLite、自带控制台、独立部署。
工作区（core）不出公网，由 core 主动拨号建立 `openfront/1` link。
