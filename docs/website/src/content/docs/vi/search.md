---
title: "Tìm cuộc trò chuyện"
description: "Mở một cuộc trò chuyện hoặc lần chạy quy trình từ tìm kiếm, thu hẹp thanh bên bằng bộ lọc siêu dữ liệu và tìm trong bản ghi hội thoại những gì thực sự đã được nói."
---

Dùng tìm kiếm để mở một cuộc trò chuyện hoặc lần chạy quy trình, dùng bộ lọc cuộc trò chuyện để thu hẹp thanh bên, và dùng tìm kiếm bản ghi hội thoại để tìm những gì thực sự đã được nói. Bộ lọc và tìm kiếm bản ghi hội thoại là hai thao tác riêng biệt với đầu vào và yêu cầu lưu trữ khác nhau.

## Mở cuộc trò chuyện hoặc lần chạy từ tìm kiếm {#open-a-chat-or-run-from-search}

Chọn nút tìm kiếm ở đầu thanh bên, hoặc nhấn Primary+S khi đang ở một cuộc trò chuyện. Khi bạn gõ, kết quả liệt kê chung các cuộc trò chuyện và [lần chạy quy trình](/vi/workflows/#runs-in-the-sidebar) khớp. Chọn một kết quả, hoặc nhấn Enter trên dòng được tô sáng, để mở cuộc trò chuyện hoặc lần chạy đó trong khung chính. Sau đó truy vấn thu hẹp thanh bên cho đến khi bạn xóa nó. Dùng các phím mũi tên Up và Down để chuyển dòng được tô sáng. Escape đóng tìm kiếm và bỏ truy vấn đã gõ, còn thanh bên giữ nguyên bộ lọc hiện tại.

Menu sắp xếp đặt kết quả theo **Phù hợp nhất**, **Hoạt động gần đây** hoặc **Thời gian tạo**. Khi đã bật [tìm kiếm bản ghi hội thoại](#enable-transcript-search), cuộc trò chuyện có bản ghi hội thoại khớp cũng xuất hiện với một đoạn trích ngắn của phần khớp và mở tại tin nhắn đó. Các tìm kiếm đã lưu được đánh dấu **Hiện trong hộp thoại tìm kiếm** xuất hiện dưới dạng nút phía trên danh sách kết quả.

## Lọc danh sách cuộc trò chuyện {#filter-the-chat-list}

Truy vấn thu hẹp thanh bên còn các cuộc trò chuyện và lần chạy khớp. Tìm kiếm đã lưu áp dụng truy vấn của nó từ một nút trên thanh bên hoặc từ menu **Thao tác khác** của thanh bên, và chọn một thẻ trên dòng cuộc trò chuyện sẽ thêm thẻ đó vào truy vấn hiện tại. Biểu ngữ phía trên danh sách hiển thị truy vấn đang hoạt động, và nút đóng của nó xóa truy vấn đó.

Tìm theo tiêu đề và siêu dữ liệu. Đặt trong dấu ngoặc kép các giá trị có dấu cách và dùng dấu sổ đứng cho các lựa chọn thay thế bên trong một toán tử:

```text
tag:review agent:claude|codex is:!archived
title:"release candidate"
parent:1785337200123456
project:api status:unread
```

Các toán tử siêu dữ liệu được hỗ trợ gồm `title:`, `tag:`, `agent:`, `model:`, `project:`, `id:`, `parent:`, `source:`, `status:active`, `status:unread` và các nhóm thứ tự `is:`. `is:!archived` loại trừ cuộc trò chuyện đã lưu trữ. Các nhóm thẻ lặp lại kết hợp các ràng buộc; dấu sổ đứng trong một nhóm đưa ra các lựa chọn thay thế.

Hãy lưu các bộ lọc hữu ích cho công việc lặp lại thay vì dựng lại chúng. Giá trị toán tử không hợp lệ cần được sửa, đừng cho rằng chúng bị bỏ qua. `is:` chấp nhận `pinned`, `normal` hoặc `archived`, có thể có tiền tố `!` để loại trừ nhóm đó.

Dùng `created-before:`, `created-after:`, `updated-before:` và `updated-after:` cho ranh giới thời gian. Giá trị chấp nhận ngày theo lịch (nửa đêm UTC) hoặc dấu thời gian đầy đủ có giây và múi giờ được chỉ định rõ:

```text
tag:review created-after:2026-10-01 updated-before:2026-10-20T12:00:00Z
```

Xem [tham chiếu tìm kiếm CLI](/vi/cli-reference/#search-and-chat-history) để biết các chế độ truy vấn cụm từ, từ, nguyên văn và tiền tố, thứ tự sắp xếp, phân trang và cách đọc kết quả có giới hạn.

## Tìm lần chạy quy trình {#find-workflow-runs}

[Lần chạy quy trình](/vi/workflows/#runs-in-the-sidebar) dùng chung danh sách và chấp nhận cùng các truy vấn. `workflow:` khớp mọi lần chạy, `workflow:release` khớp các lần chạy có tên chứa văn bản đó, `workflow:"Release notes"` khớp các lần chạy có đúng tên đó, và `workflow:id:<id>` khớp một quy trình đã lưu theo danh tính ổn định của nó qua các lần đổi tên và sửa đổi. Thêm `is:archived` để gồm cả các lần chạy đã lưu trữ.

Các bộ lọc `title:`, `project:`, `status:`, `is:`, `id:` và thời gian cũng áp dụng cho lần chạy, và văn bản thường khớp một lần chạy theo tên và đường dẫn dự án của nó. `parent:` khớp các cuộc trò chuyện và lần chạy nằm dưới một cuộc trò chuyện. `tag:`, `agent:`, `model:` và `source:` chỉ khớp cuộc trò chuyện. Kết quả khớp bản ghi hội thoại thuộc về cuộc trò chuyện, nên một lần chạy chỉ xuất hiện khi phần tóm tắt của chính nó khớp. **Xem các lần chạy** trong Quy trình đặt bộ lọc thanh bên thành các lần chạy của một quy trình đã lưu. Xóa tìm kiếm để khôi phục danh sách kết hợp.

## Bật tìm kiếm bản ghi hội thoại {#enable-transcript-search}

Mở **Cài đặt > Máy chủ > Chung** và bật tìm kiếm bản ghi hội thoại. Nó tắt theo mặc định. Việc lập chỉ mục nội dung được lưu giữ có thể mất thời gian; hãy kiểm tra tiến độ và các mục thất bại hoặc không được hỗ trợ trước khi kết luận một cụm từ không có.

Tìm kiếm hỗ trợ cụm từ, khớp từ và truy vấn nguyên văn, với thứ tự theo độ liên quan hoặc theo thời gian. Kết quả trỏ đến các vị trí bền vững trong bản ghi hội thoại thay vì chỉ mở cuộc trò chuyện ở tin nhắn mới nhất.

Tìm kiếm bản ghi hội thoại tách văn bản tại dấu cách và dấu câu, nên trong tiếng Trung và tiếng Nhật mỗi chuỗi ký tự liền mạch được tính là một từ. Tìm kiếm từ ba ký tự trở lên sẽ tìm các chuỗi bắt đầu bằng nó. Tìm kiếm ngắn hơn hoặc đặt trong ngoặc kép chỉ tìm các chuỗi khớp chính xác.

Tắt tìm kiếm bản ghi hội thoại sẽ gỡ chỉ mục của nó. Việc này không xóa cuộc trò chuyện hay lịch sử gốc của nhà cung cấp. Việc xóa bớt hoặc xóa nội dung bản ghi hội thoại cũng làm thay đổi những gì có thể tìm thấy trong các lần tìm kiếm sau.

## Tìm kiếm từ CLI {#search-from-the-cli}

Chạy với cấu hình bộ điều khiển dự định:

```sh
garcon-cli --runtime controller transcript-search enable
garcon-cli --runtime controller transcript-search status --json
garcon-cli --runtime controller search '"version bump"' --json
garcon-cli --runtime controller read <chat-id> <ordinal> -B 5 -A 5 --transcript-view-id <view-id>
```

Dùng ID cuộc trò chuyện, số thứ tự và ID chế độ xem bản ghi hội thoại được trả về để đọc ngữ cảnh có giới hạn. Kết quả tìm kiếm được lưu giữ có thể báo cáo phạm vi không đầy đủ hoặc bị cắt ngắn. Việc không có trong một chỉ mục chưa đầy đủ không chứng minh một thao tác chưa từng xảy ra.

Dùng `parent:<id>` cho các cuộc trò chuyện con được ủy quyền trực tiếp và `source:<id>` cho các fork và bàn giao trực tiếp hiển thị trong [Bản đồ trò chuyện](/vi/chat-map/). Để tìm bản ghi công việc bền vững, hãy dùng [bộ lọc ticket](/vi/tickets/) riêng.
